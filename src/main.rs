use anyhow::{bail, ensure, Context, Result};
use clap::{Args, Parser, Subcommand};
use simon_says::{controller, routing::Status};
use std::path::PathBuf;

mod guide;
mod skills;
mod ui;

#[derive(Parser)]
#[command(
    version,
    about = "Run local workflows with durable action records and isolated participants"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Open a local workflow workspace or watch saved runs read-only.
    Ui(ui::Ui),
    /// Print the embedded Markdown index or a guide for this CLI version.
    Guide {
        topic: Option<String>,
        subtopic: Option<String>,
    },
    /// Manage the Simon Says skill for Claude Code or Codex.
    Skills {
        #[command(subcommand)]
        action: skills::Action,
    },
    /// Check a workflow definition and its authoritative references.
    Validate {
        template: PathBuf,
        /// Also print each stage's roles, routes and bounds.
        #[arg(long)]
        report: bool,
    },
    /// Run a deterministic scenario against a workflow without providers, commands or Git.
    Scenario { scenario: PathBuf },
    /// Write a new integrity-checked snapshot.
    Freeze {
        template: PathBuf,
        snapshot: PathBuf,
    },
    /// Inspect a snapshot and verify its recorded digest.
    Inspect { snapshot: PathBuf },
    /// Start a new run in a new directory outside the project checkout.
    Run {
        template: PathBuf,
        #[arg(long)]
        project: PathBuf,
        #[arg(long)]
        run_dir: PathBuf,
        /// Freeze this UTF-8 file as the original task context for every role.
        #[arg(long)]
        context: Option<PathBuf>,
        /// Freeze scripted responses and serve every native agent role from them instead of a
        /// live provider. Ordinary command roles still run for real. See the authoring guide.
        #[arg(long)]
        agent_fixtures: Option<PathBuf>,
        /// Allow (on) or stop (off) agent questions; unset follows the workflow's roles.
        #[arg(long)]
        conversation: Option<Toggle>,
    },
    /// Preview, then affirm, a new linked run from a parent's verified accepted checkpoint.
    Continue {
        #[command(subcommand)]
        action: ContinueCommand,
    },
    /// Agent-to-agent helper for members of a fan-out group. Identity comes from the environment.
    Coord {
        #[command(subcommand)]
        action: CoordCommand,
    },
    /// Coordinator-led fan-out of one unit across exactly N scoped workers.
    Fanout {
        #[command(subcommand)]
        action: FanoutCommand,
    },
    /// Show durable state and the last safe checkpoint.
    Status { run_dir: PathBuf },
    /// Read-only trace: actual transitions, per-action evidence, feedback and next steps.
    Trace {
        run_dir: PathBuf,
        /// Print the machine-readable view.
        #[arg(long)]
        json: bool,
    },
    /// Read-only follow of a run until it ends or needs an operator. Exiting never stops the run.
    Watch {
        run_dir: PathBuf,
        /// One JSON object per observed change.
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 500)]
        interval_ms: u64,
        /// Stop watching (not the run) after this many seconds.
        #[arg(long)]
        timeout_seconds: Option<u64>,
    },
    /// Ask a live controller to stop the named running action. Never marks it passed.
    Cancel {
        run_dir: PathBuf,
        #[arg(long)]
        expected_action: String,
    },
    /// Continue a ready run. Uncertain preparation or running actions are never replayed.
    Resume {
        run_dir: PathBuf,
        /// Resume only if this exact clarification was just answered and no action has started since.
        #[arg(long)]
        after_answer: Option<String>,
    },
    /// Answer the run's pending clarification question. Records the answer only; then `resume`.
    Answer {
        run_dir: PathBuf,
        /// The `request_id` from `trace --json` (`state.pending_clarification`).
        #[arg(long)]
        request: String,
        /// Answer text. Visible in process listings; prefer --stdin for private text.
        #[arg(long, conflicts_with = "stdin", required_unless_present = "stdin")]
        text: Option<String>,
        /// Read the answer from standard input.
        #[arg(long)]
        stdin: bool,
    },
    /// Approve the exact reviewed checkpoint and continue the frozen route.
    Approve {
        run_dir: PathBuf,
        #[arg(long)]
        expected_commit: String,
        #[arg(long)]
        expected_digest: String,
        #[arg(long)]
        expected_approval: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Show the open participant stage's submissions so far and the ID each approval needs.
    Submissions { run_dir: PathBuf },
    /// Approve exactly the submissions an ID from `submissions` names; then `resume`.
    ApproveSubmissions {
        run_dir: PathBuf,
        #[arg(long)]
        expected_approval: String,
        /// Required for individual approvals; omitted for a group approval.
        #[arg(long)]
        participant: Option<String>,
        #[arg(long)]
        note: Option<String>,
    },
    /// Recover an interrupted initialization after verifying the recorded checkout.
    RecoverInit {
        run_dir: PathBuf,
        /// Confirm checkout processes have exited and external effects are reconciled.
        #[arg(long)]
        acknowledge_external_effects: bool,
        /// Explicitly repeat checkout only if the recorded target is absent and unregistered.
        #[arg(long, conflicts_with = "adopt_existing")]
        retry_create: bool,
        /// Explicitly adopt an existing verified checkout.
        #[arg(long, conflicts_with = "retry_create")]
        adopt_existing: bool,
    },
    /// Allow or stop agent questions in a run.
    Conversation { run_dir: PathBuf, setting: Toggle },
    /// Talk to an agent about its open question (omit --participant for an ordinary run) or
    /// a participant's submitted report. Nothing is answered, submitted or changed.
    Discuss(ParticipantMessage),
    /// Reopen one participant's assignment to replace its submitted report.
    Revise(ParticipantMessage),
    /// Remove only clean, verified review worktrees from a completed run.
    CleanupReviews {
        run_dir: PathBuf,
        #[arg(long)]
        acknowledge_processes_exited: bool,
    },
    /// Explicitly reset a controlled worktree after uncertain preparation or execution.
    Reset {
        run_dir: PathBuf,
        #[arg(long)]
        acknowledge_external_effects: bool,
    },
    /// Adopt a recorded Reviewer that echoed its exact inspected candidate, without rerunning it.
    AdoptReviewer {
        run_dir: PathBuf,
        #[arg(long)]
        expected_action: String,
        #[arg(long)]
        expected_candidate: String,
        #[arg(long)]
        acknowledge_external_effects: bool,
        #[arg(long)]
        reconcile_check: bool,
    },
    /// Adopt a recorded completed Worker after safely reconciling its checkout, then inspect before resuming.
    AdoptWorker {
        run_dir: PathBuf,
        #[arg(long)]
        expected_action: String,
        #[arg(long)]
        expected_candidate: String,
        /// Confirm processes have exited and external effects have been reconciled.
        #[arg(long)]
        acknowledge_external_effects: bool,
        /// Explicitly repeat a previously interrupted or failed adoption check after reconciliation.
        #[arg(long)]
        reconcile_check: bool,
    },
}
#[derive(Clone, Copy, clap::ValueEnum)]
enum Toggle {
    On,
    Off,
}
#[derive(Args)]
struct ParticipantMessage {
    run_dir: PathBuf,
    #[arg(long)]
    participant: Option<String>,
    #[arg(long, conflicts_with = "stdin")]
    text: Option<String>,
    #[arg(long)]
    stdin: bool,
}
impl ParticipantMessage {
    fn read(&self) -> Result<String> {
        use std::io::Read;
        if let Some(text) = &self.text {
            return Ok(text.clone());
        }
        ensure!(self.stdin, "provide --text or --stdin");
        let mut bytes = Vec::new();
        std::io::stdin()
            .take(simon_says::routing::MAX_ANSWER_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        String::from_utf8(bytes).context("message must be UTF-8")
    }
}
#[derive(Subcommand)]
enum CoordCommand {
    /// Create a channel for an existing parallel command without launching workers.
    Init {
        #[arg(long)]
        roster: PathBuf,
        #[arg(long)]
        coordinator_only: bool,
    },
    /// Show this member's assignment, every boundary and who it may contact.
    Roster,
    /// Record a note or question for another member. Body on stdin.
    Send {
        #[arg(long)]
        to: String,
        #[arg(long, default_value = "note")]
        kind: String,
        /// Retry-safe exchange id; identical content returns the prior record.
        #[arg(long)]
        id: Option<String>,
    },
    /// Send a question and wait for its reply. Body on stdin.
    Ask {
        #[arg(long)]
        to: String,
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value_t = 60)]
        seconds: u64,
    },
    /// Answer a question addressed to you (or escalated, for the coordinator). Body on stdin.
    Reply {
        #[arg(long)]
        to_exchange: String,
        #[arg(long, default_value = "answer")]
        kind: String,
        #[arg(long)]
        id: Option<String>,
    },
    /// Return new messages for you and mark them delivered.
    Read {
        /// Show the whole history, including stale replies, without marking anything.
        #[arg(long)]
        all: bool,
    },
    /// Wait for new messages, or for the reply to one question; timing out returns control.
    Wait {
        #[arg(long, default_value_t = 30)]
        seconds: u64,
        #[arg(long)]
        reply_to: Option<String>,
    },
    /// Read-only evidence for a group directory: every exchange with its disposition.
    Inspect {
        #[arg(long)]
        group_dir: PathBuf,
    },
}
#[derive(Subcommand)]
enum FanoutCommand {
    /// Command-role entry point: plan, run workers, answer questions, collect. Reads SIMON_PACKET.
    Run {
        #[arg(long)]
        config: PathBuf,
    },
}
#[derive(Args)]
struct ContinueArgs {
    /// Parent run directory; it is never modified.
    #[arg(long)]
    parent: PathBuf,
    /// Revised workflow with a [continuation] reuse contract.
    #[arg(long)]
    template: PathBuf,
    /// The parent's accepted checkpoint commit (state.accepted_commit).
    #[arg(long)]
    checkpoint: String,
    /// Contract evidence id to reuse; repeat for several.
    #[arg(long = "evidence", required = true)]
    evidence: Vec<String>,
    /// Why the continuation is being created.
    #[arg(long)]
    reason: String,
}
#[derive(Subcommand)]
enum ContinueCommand {
    /// Verify and show exactly what would be reused and what would run again. Creates nothing.
    Preview(ContinueArgs),
    /// Create the successor only if every expected value still matches the preview.
    Create {
        #[command(flatten)]
        args: ContinueArgs,
        /// New run directory outside the project checkout.
        #[arg(long)]
        run_dir: PathBuf,
        #[arg(long)]
        expected_parent_run: String,
        #[arg(long)]
        expected_parent_digest: String,
        #[arg(long)]
        expected_successor_digest: String,
        #[arg(long)]
        expected_plan: String,
        /// Confirm the parent's processes exited and its external effects are reconciled.
        #[arg(long)]
        acknowledge_external_effects: bool,
    },
}
fn print_result(record: simon_says::store::RunRecord) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&record)?);
    if record.state.status == Status::Stopped {
        bail!("workflow stopped; inspect the recorded reason")
    }
    Ok(())
}
fn request(args: &ContinueArgs) -> simon_says::continuation::Request<'_> {
    simon_says::continuation::Request {
        parent: &args.parent,
        template: &args.template,
        checkpoint: &args.checkpoint,
        evidence: &args.evidence,
        reason: &args.reason,
    }
}
fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Ui(args) => args.run()?,
        Command::Skills { action } => action.run()?,
        Command::Guide { topic, subtopic } => guide::print(topic.as_deref(), subtopic.as_deref())?,
        Command::Validate { template, report } => {
            let s = simon_says::Snapshot::create(&template)?;
            println!("valid: {}", s.sha256);
            if report {
                let workflow: simon_says::Workflow = toml::from_str(&s.template)?;
                print!("{}", simon_says::scenario::preflight_report(&workflow));
            }
        }
        Command::Scenario { scenario } => print!("{}", simon_says::scenario::run(&scenario)?),
        Command::Freeze { template, snapshot } => {
            let s = simon_says::Snapshot::create(&template)?;
            s.write_new(&snapshot)?;
            println!("frozen: {}", s.sha256);
        }
        Command::Inspect { snapshot } => {
            let s = simon_says::load_snapshot(&snapshot)?;
            println!("{}", serde_json::to_string_pretty(&s)?);
        }
        Command::Run {
            template,
            project,
            run_dir,
            context,
            agent_fixtures,
            conversation,
        } => {
            controller::initialize_with_options(
                &template,
                &project,
                &run_dir,
                context.as_deref(),
                agent_fixtures.as_deref(),
            )?;
            if let Some(setting) = conversation {
                controller::set_conversation(&run_dir, matches!(setting, Toggle::On))?;
            }
            print_result(controller::execute(&run_dir)?)?;
        }
        Command::Continue { action } => match action {
            ContinueCommand::Preview(args) => {
                let request = request(&args);
                let plan = simon_says::continuation::preview(&request)?;
                println!("{}", serde_json::to_string_pretty(&plan)?);
            }
            ContinueCommand::Create {
                args,
                run_dir,
                expected_parent_run,
                expected_parent_digest,
                expected_successor_digest,
                expected_plan,
                acknowledge_external_effects,
            } => {
                let request = request(&args);
                let expected = simon_says::continuation::Expected {
                    parent_run_id: &expected_parent_run,
                    parent_digest: &expected_parent_digest,
                    successor_digest: &expected_successor_digest,
                    plan_digest: &expected_plan,
                };
                let record = simon_says::continuation::create(
                    &request,
                    &run_dir,
                    &expected,
                    acknowledge_external_effects,
                )?;
                println!("{}", serde_json::to_string_pretty(&record)?);
                eprintln!("continuation created and ready; nothing has run. Inspect with status, then `resume`");
            }
        },
        Command::Coord { action } => coord(action)?,
        Command::Fanout { action } => match action {
            FanoutCommand::Run { config } => {
                let packet: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(
                    std::env::var("SIMON_PACKET").context("SIMON_PACKET is not set")?,
                )?)?;
                let id = packet["action_id"].clone();
                let out = simon_says::fanout::run(&config)?;
                println!(
                    "{}",
                    serde_json::json!({"action_id": id, "outcome": if out.ok {"complete"} else {"blocked"},
                        "report": out.report, "candidate_commit": out.candidate})
                );
            }
        },
        Command::Conversation { run_dir, setting } => {
            controller::set_conversation(&run_dir, matches!(setting, Toggle::On))?
        }
        Command::Discuss(message) => {
            let reply = simon_says::conversation::discuss(
                &message.run_dir,
                message.participant.as_deref(),
                &message.read()?,
            )?;
            println!("{}", serde_json::to_string_pretty(&reply)?);
        }
        Command::Revise(message) => {
            simon_says::conversation::revise(
                &message.run_dir,
                message
                    .participant
                    .as_deref()
                    .context("revise needs --participant")?,
                &message.read()?,
            )?;
            println!(
                "participant reopened; next: {}",
                simon_says::resume_guidance(&message.run_dir)
            );
        }
        Command::Status { run_dir } => {
            let mut value = serde_json::to_value(controller::status(&run_dir)?)?;
            if let Some(lineage) = simon_says::store::RunStore::read_verified(&run_dir)?
                .1
                .continuation
            {
                value["continuation"] = serde_json::to_value(lineage)?;
            }
            println!("{}", serde_json::to_string_pretty(&value)?)
        }
        Command::Trace { run_dir, json } => {
            let view = simon_says::trace::collect(&run_dir)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                print!("{}", simon_says::trace::render(&view));
            }
        }
        Command::Watch {
            run_dir,
            json,
            interval_ms,
            timeout_seconds,
        } => simon_says::trace::watch(
            &run_dir,
            std::time::Duration::from_millis(interval_ms.clamp(50, 60_000)),
            timeout_seconds.map(std::time::Duration::from_secs),
            json,
            &mut std::io::stdout(),
        )?,
        Command::Cancel {
            run_dir,
            expected_action,
        } => println!(
            "{}",
            controller::request_cancel(&run_dir, &expected_action)?
        ),
        Command::Resume {
            run_dir,
            after_answer,
        } => print_result(controller::resume(&run_dir, after_answer.as_deref())?)?,
        Command::Answer {
            run_dir,
            request,
            text,
            stdin,
        } => {
            use std::io::Read;
            let answer = match text {
                Some(text) => text,
                None => {
                    ensure!(stdin, "provide --text or --stdin");
                    let mut bytes = Vec::new();
                    std::io::stdin()
                        .take(simon_says::routing::MAX_ANSWER_BYTES as u64 + 1)
                        .read_to_end(&mut bytes)?;
                    String::from_utf8(bytes).context("answer must be UTF-8")?
                }
            };
            let record = controller::answer(&run_dir, &request, answer)?;
            println!(
                "{}",
                serde_json::json!({"schema": 1, "result": "answered", "run_id": record.run_id,
                    "request_id": request, "status": record.state.status,
                    "next": simon_says::resume_guidance(&run_dir)})
            );
        }
        Command::Submissions { run_dir } => println!(
            "{}",
            serde_json::to_string_pretty(&simon_says::submissions(&run_dir)?)?
        ),
        Command::ApproveSubmissions {
            run_dir,
            expected_approval,
            participant,
            note,
        } => {
            simon_says::approve_submissions(
                &run_dir,
                participant.as_deref(),
                &expected_approval,
                note,
            )?;
            println!("approval recorded; resume a paused run to advance");
        }
        Command::Approve {
            run_dir,
            expected_commit,
            expected_digest,
            expected_approval,
            note,
        } => {
            let record = controller::approve(
                &run_dir,
                &expected_commit,
                &expected_digest,
                &expected_approval,
                note,
            )?;
            if record.state.status == Status::Ready {
                print_result(controller::execute(&run_dir)?)?;
            } else {
                print_result(record)?;
            }
        }
        Command::RecoverInit {
            run_dir,
            acknowledge_external_effects,
            retry_create,
            adopt_existing,
        } => {
            controller::recover_initialization(
                &run_dir,
                acknowledge_external_effects,
                retry_create,
                adopt_existing,
            )?;
            println!("initialization recovered; inspect status before resuming");
        }
        Command::CleanupReviews {
            run_dir,
            acknowledge_processes_exited,
        } => {
            if !acknowledge_processes_exited {
                bail!("confirm all action processes and descendants have exited with --acknowledge-processes-exited");
            }
            let count = simon_says::cleanup::cleanup_reviews(&run_dir)?;
            println!("removed {count} verified review worktree(s); action evidence and worker checkout retained");
        }
        Command::Reset {
            run_dir,
            acknowledge_external_effects,
        } => {
            controller::reset(&run_dir, acknowledge_external_effects)?;
            println!("reset to recorded checkpoint; inspect status before resuming");
        }
        Command::AdoptReviewer {
            run_dir,
            expected_action,
            expected_candidate,
            acknowledge_external_effects,
            reconcile_check,
        } => {
            let record = simon_says::adopt_reviewer::adopt(
                &run_dir,
                &expected_action,
                &expected_candidate,
                acknowledge_external_effects,
                reconcile_check,
            )?;
            print_result(record)?;
        }
        Command::AdoptWorker {
            run_dir,
            expected_action,
            expected_candidate,
            acknowledge_external_effects,
            reconcile_check,
        } => {
            let record = simon_says::adopt_worker::adopt(
                &run_dir,
                &expected_action,
                &expected_candidate,
                acknowledge_external_effects,
                reconcile_check,
            )?;
            print_result(record)?;
        }
    }
    Ok(())
}

fn coord(action: CoordCommand) -> Result<()> {
    use simon_says::coordination::{read_body, Channel, Identity, Kind};
    let print = |v: serde_json::Value| -> Result<()> {
        println!("{}", serde_json::to_string_pretty(&v)?);
        Ok(())
    };
    if let CoordCommand::Init {
        roster,
        coordinator_only,
    } = &action
    {
        let dir = simon_says::coordination::Group::for_action(roster, !coordinator_only)?;
        return print(serde_json::json!({"group_dir": dir}));
    }
    if let CoordCommand::Inspect { group_dir } = &action {
        return print(Channel::open(group_dir)?.inspect()?);
    }
    let me = Identity::from_env()?;
    let ch = Channel::open(&me.dir)?;
    let (id, a) = (me.member.as_str(), me.attempt.as_str());
    match action {
        CoordCommand::Roster => print(ch.roster(id)?),
        CoordCommand::Send { to, kind, id: xid } => {
            let kind = match kind.as_str() {
                "note" => Kind::Note,
                "question" => Kind::Question,
                _ => bail!("kind is note or question"),
            };
            let e = ch.send(id, a, &to, kind, xid.as_deref(), &read_body(None)?)?;
            print(
                serde_json::json!({"status": "recorded", "id": e.id, "seq": e.seq,
                "note": "recorded durably; recipients see it only when they read or wait"}),
            )
        }
        CoordCommand::Ask {
            to,
            id: xid,
            seconds,
        } => {
            let e = ch.send(
                id,
                a,
                &to,
                Kind::Question,
                xid.as_deref(),
                &read_body(None)?,
            )?;
            let got = ch.wait(id, a, seconds, Some(&e.id))?;
            match got.first() {
                Some(r) => print(
                    serde_json::json!({"status": r.kind, "id": e.id, "from": r.from,
                    "on_behalf_of": r.on_behalf_of, "body": r.body}),
                ),
                None => print(serde_json::json!({"status": "timeout", "id": e.id,
                    "note": "no reply yet; continue, or `coord wait --reply-to ID` later. A late reply stays addressed to this attempt."})),
            }
        }
        CoordCommand::Reply {
            to_exchange,
            kind,
            id: xid,
        } => {
            let kind = match kind.as_str() {
                "answer" => Kind::Answer,
                "unresolved" => Kind::Unresolved,
                _ => bail!("kind is answer or unresolved"),
            };
            let e = ch.reply(id, a, &to_exchange, kind, xid.as_deref(), &read_body(None)?)?;
            print(serde_json::json!({"status": "recorded", "id": e.id, "stale": e.stale}))
        }
        CoordCommand::Read { all } => print(serde_json::json!({"messages": ch.read(id, a, all)?})),
        CoordCommand::Wait { seconds, reply_to } => {
            let m = ch.wait(id, a, seconds, reply_to.as_deref())?;
            print(
                serde_json::json!({"status": if m.is_empty() {"timeout"} else {"messages"}, "messages": m}),
            )
        }
        CoordCommand::Init { .. } | CoordCommand::Inspect { .. } => unreachable!(),
    }
}
