//! Durable agent-to-agent communication for one parallel group.
//!
//! A group directory lives outside every Git checkout. `group.json` is written once and never
//! changed; `ledger.json` holds every exchange and is replaced atomically under a short
//! dedicated lock that is never held across a provider call, a child wait or a run lock.
//! Messages are information. They never grant write scope, routes or approvals.
use anyhow::{bail, ensure, Context, Result};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub const COORDINATOR: &str = "coordinator";
pub const MAX_BODY_BYTES: usize = 8 * 1024;
pub const MAX_EXCHANGES: usize = 400;
pub const MAX_SENDS_PER_MEMBER: usize = 40;
pub const ENV_DIR: &str = "SIMON_COORD_DIR";
pub const ENV_MEMBER: &str = "SIMON_COORD_MEMBER";
pub const ENV_ATTEMPT: &str = "SIMON_COORD_ATTEMPT";

/// One assignment. `owns` entries are exact files or directories ending in `/`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub id: String,
    pub purpose: String,
    pub owns: Vec<String>,
    #[serde(default)]
    pub excludes: Vec<String>,
    pub result: String,
    #[serde(default)]
    pub interface: String,
}

/// Immutable identity of a group, bound to its parent run, stage visit and baseline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub schema: u32,
    pub id: String,
    pub run_id: String,
    pub stage: String,
    pub visit: u32,
    pub origin_action: String,
    pub baseline: String,
    pub workers: u32,
    pub peers: bool,
    pub plan_sha256: String,
    pub config_sha256: String,
    pub max_wait_seconds: u64,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Note,
    Question,
    Answer,
    Unresolved,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Exchange {
    pub id: String,
    pub seq: u64,
    pub from: String,
    pub to: String,
    pub kind: Kind,
    /// Sender's action identity when sent. Used to keep replies from reaching a replacement.
    pub attempt: String,
    pub reply_to: Option<String>,
    pub body: String,
    pub sha256: String,
    pub at_ms: u64,
    pub delivered: bool,
    /// A reply whose asker started a new attempt. Kept as evidence, never delivered.
    pub stale: bool,
    /// A peer question handed to the coordinator.
    pub escalated: bool,
    /// Set on a reply the coordinator gave for an escalated question.
    pub on_behalf_of: Option<String>,
    /// Set on a question nobody can answer any longer.
    pub abandoned: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    pub next_seq: u64,
    pub attempts: BTreeMap<String, String>,
    pub coordinator_calls: u32,
    pub exchanges: Vec<Exchange>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

impl Group {
    /// Existing parallel commands can supply their own roster without starting a planner.
    pub fn for_action(roster: &Path, peers: bool) -> Result<PathBuf> {
        let path = PathBuf::from(std::env::var_os("SIMON_PACKET").context("missing SIMON_PACKET")?);
        let action = path.parent().context("missing action directory")?;
        let root = action
            .parent()
            .and_then(Path::parent)
            .context("missing run directory")?;
        let (record, _) = crate::store::RunStore::read_verified(root)?;
        let packet: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
        let id = record
            .state
            .action_id
            .as_deref()
            .context("no active action")?;
        ensure!(
            record.state.status == crate::routing::Status::Running
                && packet["action_id"] == id
                && packet["run_id"] == record.run_id
                && action == root.join("actions").join(id),
            "expected the active parent action"
        );
        let members: Vec<Member> = serde_json::from_slice(&fs::read(roster)?)?;
        ensure!(!members.is_empty(), "empty roster");
        let mut ids = std::collections::BTreeSet::new();
        for m in &members {
            ensure!(
                crate::identifier(&m.id) && m.id != COORDINATOR && ids.insert(&m.id),
                "invalid or duplicate member id"
            );
        }
        let dir = action.join("coordination");
        let group = Group {
            schema: 2,
            id: id.into(),
            run_id: record.run_id,
            stage: record.state.stage.clone(),
            visit: record.state.stage_transitions,
            origin_action: id.into(),
            baseline: crate::store::recovery_commit(&record.state).into(),
            workers: members.len().try_into()?,
            peers,
            plan_sha256: digest(&serde_json::to_string(&members)?),
            config_sha256: record.snapshot_digest,
            max_wait_seconds: 120,
            members,
        };
        Self::create(&dir, &group)?;
        Ok(dir)
    }

    pub fn create(dir: &Path, group: &Group) -> Result<()> {
        fs::create_dir_all(dir)?;
        if group.schema == 2 {
            fs::create_dir(dir.join("mailbox"))?;
        }
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join("group.json"))
            .context("group identity already exists")?;
        serde_json::to_writer_pretty(&mut f, group)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        Ok(())
    }
    pub fn load(dir: &Path) -> Result<Group> {
        let text = fs::read_to_string(dir.join("group.json")).context("read group.json")?;
        let group: Group = serde_json::from_str(&text).context("parse group.json")?;
        ensure!(matches!(group.schema, 1 | 2), "unsupported group schema");
        Ok(group)
    }
}

/// Handle on a group's channel. Identity is supplied by the caller, derived from its
/// assignment (environment), never from message text.
pub struct Channel {
    pub dir: PathBuf,
    pub group: Group,
}

impl Channel {
    pub fn open(dir: &Path) -> Result<Channel> {
        Ok(Channel {
            dir: dir.to_path_buf(),
            group: Group::load(dir)?,
        })
    }

    // Schema 1 kept the ledger beside the plan. Never grant a sandbox that whole tree.
    fn ledger_dir(&self) -> PathBuf {
        if self.group.schema == 1 {
            self.dir.clone()
        } else {
            self.dir.join("mailbox")
        }
    }

    fn has(&self, id: &str) -> bool {
        id == COORDINATOR || self.group.members.iter().any(|m| m.id == id)
    }

    /// Run `f` on the ledger under the short lock and persist atomically if it succeeds.
    pub fn with_ledger<R>(&self, f: impl FnOnce(&mut Ledger) -> Result<R>) -> Result<R> {
        let dir = self.ledger_dir();
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("ledger.lock"))?;
        lock.lock_exclusive()?;
        let path = dir.join("ledger.json");
        let mut ledger: Ledger = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).context("corrupt ledger")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger::default(),
            Err(e) => return Err(e.into()),
        };
        let before = ledger.clone();
        let out = f(&mut ledger)?;
        if ledger == before {
            return Ok(out);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
        serde_json::to_writer_pretty(&mut tmp, &ledger)?;
        tmp.write_all(b"\n")?;
        tmp.as_file().sync_all()?;
        tmp.persist(&path).map_err(|e| e.error)?;
        fs::File::open(&dir)?.sync_all()?;
        drop(lock);
        Ok(out)
    }

    pub fn snapshot(&self) -> Result<Ledger> {
        // Atomic replacements allow inspection without taking a lock or creating files.
        match fs::read(self.ledger_dir().join("ledger.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).context("corrupt ledger"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Ledger::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Record a note or question. Retrying the same id with identical content returns the
    /// prior record; changed content under that id is rejected.
    pub fn send(
        &self,
        me: &str,
        attempt: &str,
        to: &str,
        kind: Kind,
        id: Option<&str>,
        body: &str,
    ) -> Result<Exchange> {
        ensure!(
            matches!(kind, Kind::Note | Kind::Question),
            "send accepts note or question"
        );
        self.record(me, attempt, to, kind, id, None, body)
    }

    #[allow(clippy::too_many_arguments)]
    fn record(
        &self,
        me: &str,
        attempt: &str,
        to: &str,
        kind: Kind,
        id: Option<&str>,
        reply_to: Option<&str>,
        body: &str,
    ) -> Result<Exchange> {
        ensure!(self.has(me), "{me} is not a member of this group");
        ensure!(self.has(to), "{to} is not a member of this group");
        ensure!(me != to, "cannot address yourself");
        ensure!(!body.trim().is_empty(), "message body is empty");
        ensure!(
            body.len() <= MAX_BODY_BYTES,
            "message body exceeds {MAX_BODY_BYTES} bytes"
        );
        if reply_to.is_none() && me != COORDINATOR && to != COORDINATOR {
            ensure!(
                self.group.peers,
                "direct peer contact is disabled for this group; address {COORDINATOR}"
            );
        }
        let id = match id {
            Some(id) => {
                ensure!(
                    !id.is_empty()
                        && id.len() <= 64
                        && id
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
                    "invalid exchange id"
                );
                id.to_string()
            }
            None => uuid::Uuid::new_v4().to_string(),
        };
        self.with_ledger(|l| {
            if let Some(prior) = l.exchanges.iter().find(|e| e.id == id) {
                ensure!(
                    prior.from == me
                        && prior.attempt == attempt
                        && prior.to == to
                        && prior.kind == kind
                        && prior.reply_to.as_deref() == reply_to
                        && prior.body == body,
                    "exchange id {id} already recorded with different content"
                );
                return Ok(prior.clone());
            }
            // Reserve room for one answer per question, even during a flood of notes.
            let questions = l
                .exchanges
                .iter()
                .filter(|e| e.kind == Kind::Question)
                .count();
            let replies = l.exchanges.iter().filter(|e| e.reply_to.is_some()).count();
            let needed = match kind {
                Kind::Question => 2,
                Kind::Note => 1,
                Kind::Answer | Kind::Unresolved => 0,
            };
            ensure!(
                l.exchanges.len() + questions - replies + needed <= MAX_EXCHANGES,
                "group exchange limit reached"
            );
            let sent = l.exchanges.iter().filter(|e| e.from == me).count();
            ensure!(
                me == COORDINATOR || sent < MAX_SENDS_PER_MEMBER,
                "per-member send limit of {MAX_SENDS_PER_MEMBER} reached"
            );
            l.attempts.insert(me.to_string(), attempt.to_string());
            let mut stale = false;
            let mut escalated = false;
            let mut on_behalf_of = None;
            if let Some(q) = reply_to {
                let question = l
                    .exchanges
                    .iter()
                    .find(|e| e.id == q)
                    .context("no such question")?;
                ensure!(question.kind == Kind::Question, "{q} is not a question");
                ensure!(question.from == to, "reply must go to the asker");
                ensure!(
                    !l.exchanges.iter().any(|e| e.reply_to.as_deref() == Some(q)),
                    "question {q} already has a reply"
                );
                ensure!(!question.abandoned, "question {q} was abandoned");
                if question.to != me {
                    ensure!(
                        me == COORDINATOR && question.escalated,
                        "only the addressee, or the coordinator after escalation, may reply"
                    );
                    on_behalf_of = Some(question.to.clone());
                }
                stale = l
                    .attempts
                    .get(&question.from)
                    .is_some_and(|a| *a != question.attempt);
                escalated = question.escalated;
            }
            let seq = l.next_seq + 1;
            l.next_seq = seq;
            let exchange = Exchange {
                id,
                seq,
                from: me.to_string(),
                to: to.to_string(),
                kind,
                attempt: attempt.to_string(),
                reply_to: reply_to.map(String::from),
                body: body.to_string(),
                sha256: digest(body),
                at_ms: now_ms(),
                delivered: false,
                stale,
                escalated,
                on_behalf_of,
                abandoned: false,
            };
            l.exchanges.push(exchange.clone());
            Ok(exchange)
        })
    }

    /// Answer one open question. `kind` is `Answer` or `Unresolved`.
    pub fn reply(
        &self,
        me: &str,
        attempt: &str,
        question: &str,
        kind: Kind,
        id: Option<&str>,
        body: &str,
    ) -> Result<Exchange> {
        ensure!(
            matches!(kind, Kind::Answer | Kind::Unresolved),
            "reply kind is answer or unresolved"
        );
        let asker = self
            .snapshot()?
            .exchanges
            .into_iter()
            .find(|e| e.id == question)
            .context("no such question")?
            .from;
        self.record(me, attempt, &asker, kind, id, Some(question), body)
    }

    /// Undelivered, non-stale messages for `me`; marks them delivered. `all` returns the
    /// whole history including stale replies without changing it.
    pub fn read(&self, me: &str, attempt: &str, all: bool) -> Result<Vec<Exchange>> {
        self.receive(me, attempt, all, None)
    }

    fn receive(
        &self,
        me: &str,
        attempt: &str,
        all: bool,
        reply_to: Option<&str>,
    ) -> Result<Vec<Exchange>> {
        ensure!(self.has(me), "{me} is not a member of this group");
        self.with_ledger(|l| {
            if !all {
                l.attempts.insert(me.to_string(), attempt.to_string());
            }
            let questions: std::collections::BTreeSet<_> = l
                .exchanges
                .iter()
                .filter(|q| q.kind == Kind::Question && q.from == me && q.attempt == attempt)
                .map(|q| q.id.clone())
                .collect();
            let mut out = Vec::new();
            for e in l.exchanges.iter_mut().filter(|e| e.to == me) {
                if all {
                    out.push(e.clone());
                    continue;
                }
                if e.reply_to.as_ref().is_some_and(|q| !questions.contains(q)) {
                    e.stale = true;
                }
                // A targeted wait can replay its answer, but must not consume other mail.
                let matches = match reply_to {
                    Some(q) => e.reply_to.as_deref() == Some(q),
                    None => !e.delivered,
                };
                if matches && !e.stale && !e.abandoned {
                    e.delivered = true;
                    out.push(e.clone());
                }
            }
            Ok(out)
        })
    }

    /// Wait up to `seconds` (capped by the group) for new mail, or for the reply to `reply_to`.
    /// Returns an empty list on timeout so the caller keeps its time to finish or report.
    pub fn wait(
        &self,
        me: &str,
        attempt: &str,
        seconds: u64,
        reply_to: Option<&str>,
    ) -> Result<Vec<Exchange>> {
        let deadline =
            Instant::now() + Duration::from_secs(seconds.min(self.group.max_wait_seconds));
        loop {
            let got = self.receive(me, attempt, false, reply_to)?;
            if !got.is_empty() {
                return Ok(got);
            }
            if Instant::now() >= deadline {
                return Ok(Vec::new());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Hand a peer question to the coordinator.
    pub fn escalate(&self, question: &str) -> Result<()> {
        self.with_ledger(|l| {
            let e = l
                .exchanges
                .iter_mut()
                .find(|e| e.id == question && e.kind == Kind::Question)
                .context("no such question")?;
            e.escalated = true;
            Ok(())
        })
    }

    pub fn abandon(&self, question: &str) -> Result<()> {
        self.with_ledger(|l| {
            if let Some(e) = l.exchanges.iter_mut().find(|e| e.id == question) {
                e.abandoned = true;
            }
            Ok(())
        })
    }

    pub fn bump_coordinator_calls(&self) -> Result<u32> {
        self.with_ledger(|l| {
            l.coordinator_calls += 1;
            Ok(l.coordinator_calls)
        })
    }

    /// Questions with no reply whose asker is still in the attempt that asked.
    pub fn open_questions(&self) -> Result<Vec<Exchange>> {
        let l = self.snapshot()?;
        Ok(l.exchanges
            .iter()
            .filter(|q| {
                q.kind == Kind::Question
                    && !q.abandoned
                    && !l
                        .exchanges
                        .iter()
                        .any(|r| r.reply_to.as_deref() == Some(&q.id))
                    && l.attempts.get(&q.from).is_none_or(|a| *a == q.attempt)
            })
            .cloned()
            .collect())
    }

    /// Read-only evidence: every exchange with its disposition.
    pub fn inspect(&self) -> Result<serde_json::Value> {
        let l = self.snapshot()?;
        let rows: Vec<_> = l
            .exchanges
            .iter()
            .map(|e| {
                let answered = l
                    .exchanges
                    .iter()
                    .any(|r| r.reply_to.as_deref() == Some(&e.id));
                let disposition = if e.stale {
                    "stale"
                } else if e.abandoned {
                    "abandoned"
                } else if e.kind == Kind::Question && answered {
                    "answered"
                } else if e.delivered {
                    "delivered"
                } else {
                    "recorded"
                };
                serde_json::json!({"seq": e.seq, "id": e.id, "from": e.from, "to": e.to,
                    "kind": e.kind, "reply_to": e.reply_to, "attempt": e.attempt,
                    "disposition": disposition, "escalated": e.escalated,
                    "on_behalf_of": e.on_behalf_of, "bytes": e.body.len(), "sha256": e.sha256})
            })
            .collect();
        Ok(
            serde_json::json!({"group": self.group.id, "peers": self.group.peers,
            "workers": self.group.workers, "coordinator_calls": l.coordinator_calls,
            "exchanges": rows}),
        )
    }

    /// What a member may see and do. Includes every assignment's boundary.
    pub fn roster(&self, me: &str) -> Result<serde_json::Value> {
        ensure!(self.has(me), "{me} is not a member of this group");
        let contacts: Vec<&str> = if me == COORDINATOR || self.group.peers {
            self.group
                .members
                .iter()
                .map(|m| m.id.as_str())
                .filter(|m| *m != me)
                .chain(if me == COORDINATOR {
                    None
                } else {
                    Some(COORDINATOR)
                })
                .collect()
        } else {
            vec![COORDINATOR]
        };
        Ok(
            serde_json::json!({"me": me, "group": self.group.id, "peers_allowed": self.group.peers,
            "contacts": contacts, "max_wait_seconds": self.group.max_wait_seconds,
            "max_body_bytes": MAX_BODY_BYTES, "members": self.group.members}),
        )
    }
}

/// Identity of the calling assignment, taken from the environment set by the group owner.
pub struct Identity {
    pub dir: PathBuf,
    pub member: String,
    pub attempt: String,
}

impl Identity {
    pub fn from_env() -> Result<Identity> {
        let dir = std::env::var_os(ENV_DIR)
            .context(format!("{ENV_DIR} is not set; this is not a group member"))?;
        let member = std::env::var(ENV_MEMBER).context(format!("{ENV_MEMBER} is not set"))?;
        // Each Simon action has its own directory; a replacement action is a new attempt.
        let attempt = std::env::var(ENV_ATTEMPT).ok().or_else(|| {
            let p = PathBuf::from(std::env::var_os("SIMON_PACKET")?);
            Some(p.parent()?.file_name()?.to_string_lossy().into_owned())
        });
        Ok(Identity {
            dir: PathBuf::from(dir),
            member,
            attempt: attempt.unwrap_or_else(|| "none".into()),
        })
    }
}

pub fn read_body(text: Option<String>) -> Result<String> {
    use std::io::Read;
    if let Some(t) = text {
        return Ok(t);
    }
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_BODY_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BODY_BYTES {
        bail!("message body exceeds {MAX_BODY_BYTES} bytes");
    }
    String::from_utf8(bytes).context("message must be UTF-8")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(peers: bool) -> (tempfile::TempDir, Channel) {
        let t = tempfile::tempdir().unwrap();
        let m = |id: &str| Member {
            id: id.into(),
            purpose: "p".into(),
            owns: vec![format!("{id}/")],
            excludes: vec![],
            result: "r".into(),
            interface: String::new(),
        };
        let g = Group {
            schema: 1,
            id: "g".into(),
            run_id: "r".into(),
            stage: "s".into(),
            visit: 0,
            origin_action: "a".into(),
            baseline: "b".into(),
            workers: 2,
            peers,
            plan_sha256: "x".into(),
            config_sha256: "y".into(),
            max_wait_seconds: 1,
            members: vec![m("w1"), m("w2")],
        };
        let dir = t.path().join("g");
        Group::create(&dir, &g).unwrap();
        (t, Channel::open(&dir).unwrap())
    }

    #[test]
    fn send_is_idempotent_and_rejects_changed_content() {
        let (_t, c) = channel(true);
        let a = c
            .send("w1", "a1", "w2", Kind::Note, Some("x1"), "hello")
            .unwrap();
        let b = c
            .send("w1", "a1", "w2", Kind::Note, Some("x1"), "hello")
            .unwrap();
        assert_eq!(a.seq, b.seq);
        assert!(c
            .send("w1", "a1", "w2", Kind::Note, Some("x1"), "other")
            .is_err());
        assert_eq!(c.snapshot().unwrap().exchanges.len(), 1);
    }

    #[test]
    fn policy_roster_and_bounds() {
        let (_t, c) = channel(false);
        assert!(c.send("w1", "a", "w2", Kind::Note, None, "hi").is_err());
        assert!(c
            .send("w1", "a", COORDINATOR, Kind::Note, None, "hi")
            .is_ok());
        assert!(c.send("w1", "a", "ghost", Kind::Note, None, "hi").is_err());
        assert!(c.send("w1", "a", "w1", Kind::Note, None, "hi").is_err());
        assert!(c
            .send(
                "w1",
                "a",
                COORDINATOR,
                Kind::Note,
                None,
                &"x".repeat(MAX_BODY_BYTES + 1)
            )
            .is_err());
        assert_eq!(
            c.roster("w1").unwrap()["contacts"],
            serde_json::json!([COORDINATOR])
        );
        // The coordinator may still address any member.
        assert!(c
            .send(COORDINATOR, "c", "w2", Kind::Note, None, "fyi")
            .is_ok());
    }

    #[test]
    fn replies_bind_to_one_open_question_and_respondent() {
        let (_t, c) = channel(true);
        let q = c
            .send("w1", "a1", "w2", Kind::Question, None, "q?")
            .unwrap();
        // A third party cannot answer; the coordinator cannot until escalation.
        assert!(c
            .reply("w1", "a1", &q.id, Kind::Answer, None, "me")
            .is_err());
        assert!(c
            .reply(COORDINATOR, "c", &q.id, Kind::Answer, None, "no")
            .is_err());
        let r = c
            .reply("w2", "a2", &q.id, Kind::Answer, None, "yes")
            .unwrap();
        assert!(!r.stale);
        assert!(c
            .reply("w2", "a2", &q.id, Kind::Answer, None, "again")
            .is_err());
        let got = c.wait("w1", "a1", 1, Some(&q.id)).unwrap();
        assert_eq!(got[0].body, "yes");
        assert!(c.open_questions().unwrap().is_empty());
    }

    #[test]
    fn escalation_lets_the_coordinator_answer_for_a_gone_peer() {
        let (_t, c) = channel(true);
        let q = c
            .send("w1", "a1", "w2", Kind::Question, None, "q?")
            .unwrap();
        c.escalate(&q.id).unwrap();
        let r = c
            .reply(COORDINATOR, "c", &q.id, Kind::Answer, None, "plan says x")
            .unwrap();
        assert_eq!(r.on_behalf_of.as_deref(), Some("w2"));
    }

    #[test]
    fn reply_to_a_replaced_attempt_is_stale_and_not_delivered() {
        let (_t, c) = channel(true);
        let q = c
            .send("w1", "old", "w2", Kind::Question, None, "q?")
            .unwrap();
        // w1 restarts as a new attempt before the answer arrives.
        c.read("w1", "new", false).unwrap();
        assert!(
            c.open_questions().unwrap().is_empty(),
            "old-attempt question must not be serviced"
        );
        let r = c
            .reply("w2", "a2", &q.id, Kind::Answer, None, "late")
            .unwrap();
        assert!(r.stale);
        assert!(c.read("w1", "new", false).unwrap().is_empty());
        assert!(c.wait("w1", "new", 0, Some(&q.id)).unwrap().is_empty());
        assert_eq!(
            c.read("w1", "new", true).unwrap().len(),
            1,
            "stale reply stays visible as evidence"
        );
    }

    #[test]
    fn targeted_wait_preserves_other_mail_and_binds_replies_to_the_asker_attempt() {
        let (_t, c) = channel(true);
        let q = c.send("w1", "a", "w2", Kind::Question, None, "q?").unwrap();
        c.send("w2", "b", "w1", Kind::Note, None, "other").unwrap();
        c.reply("w2", "b", &q.id, Kind::Answer, None, "yes")
            .unwrap();
        for _ in 0..2 {
            assert_eq!(c.wait("w1", "a", 0, Some(&q.id)).unwrap()[0].body, "yes");
        }
        assert_eq!(c.read("w1", "a", false).unwrap()[0].body, "other");
        assert!(c.wait("w1", "next", 0, Some(&q.id)).unwrap().is_empty());
    }

    #[test]
    fn wait_times_out_and_read_marks_delivery_once() {
        let (_t, c) = channel(true);
        assert!(c.wait("w1", "a", 0, None).unwrap().is_empty());
        c.send("w2", "b", "w1", Kind::Note, None, "n").unwrap();
        assert_eq!(c.read("w1", "a", false).unwrap().len(), 1);
        assert!(c.read("w1", "a", false).unwrap().is_empty());
    }
}
