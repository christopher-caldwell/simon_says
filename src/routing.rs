//! Pure transition logic; execution and checkpoint checks are in the controller.
use crate::{Stage, Workflow};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Gate {
    Worker,
    Reviewer,
    Unblocker,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Initializing,
    Ready,
    Preparing,
    Running,
    Stopped,
    AwaitingApproval,
    ApprovalChecking,
    AdoptionChecking,
    /// A role asked a question; nothing runs until an explicit answer is recorded.
    AwaitingClarification,
    /// A participant stage is paused for the operator: a question or a required approval.
    AwaitingParticipants,
    Complete,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub action_id: String,
    pub outcome: String,
    #[serde(deserialize_with = "deserialize_report")]
    pub report: String,
    pub candidate_commit: Option<String>,
    pub inspected_commit: Option<String>,
    /// A declared route label, selected by the configured gate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
    /// Freeform question; present only with outcome `clarify`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
}
// Reports are opaque feedback. Preserve structured objects as JSON text; routing
// never interprets their fields. All identity and outcome checks remain strict.
fn deserialize_report<'de, D>(deserializer: D) -> std::result::Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    match serde_json::Value::deserialize(deserializer)? {
        serde_json::Value::String(value) => Ok(value),
        serde_json::Value::Object(value) if !value.is_empty() => {
            serde_json::to_string(&value).map_err(D::Error::custom)
        }
        _ => Err(D::Error::custom(
            "report must be a string or nonempty JSON object",
        )),
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub approval_id: String,
    pub review_action: String,
    pub stage: String,
    pub commit: String,
    pub snapshot_digest: String,
    pub approved_at_unix: u64,
    pub note: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingApproval {
    pub approval_id: String,
    pub stage: String,
    pub review_action: String,
    pub commit: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
}
pub const MAX_QUESTION_BYTES: usize = 4096;
pub const MAX_ANSWER_BYTES: usize = 16 * 1024;
/// An open question. `request_id` is opaque, random per ask and persisted here; `answer`
/// accepts it only while this exact question is pending for this run's stage, gate and visit.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingClarification {
    pub request_id: String,
    pub action_id: String,
    pub stage: String,
    pub gate: Gate,
    pub role: String,
    /// `stage_transitions` when asked: distinguishes revisits of the same stage.
    pub visit: u32,
    pub author: String,
    pub question: String,
    /// The role's freeform report sent with the question.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub report: String,
}
/// An answered question, kept for the current stage visit and given only to the same role and gate.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Clarification {
    pub request_id: String,
    pub action_id: String,
    pub stage: String,
    pub gate: Gate,
    pub role: String,
    pub visit: u32,
    pub question: String,
    /// The role's freeform report sent with the question.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub report: String,
    pub answer: String,
    pub answered_at_unix: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transition {
    pub from_stage: String,
    pub to_stage: String,
    pub reviewed_commit: String,
    pub review_action: String,
    pub selected_route: Option<String>,
    /// The completed role's report, supplied to the next role.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    /// Review feedback, when the workflow chose to review the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_report: Option<String>,
    /// One report per participant of a participant stage, each kept as its own value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub submissions: Vec<Submission>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    pub participant: String,
    pub role: String,
    /// Configured values; null means the provider's default.
    pub model: Option<String>,
    pub effort: Option<String>,
    /// The participant's accepted checkpoint. Simon does not merge it.
    pub commit: String,
    pub run_dir: std::path::PathBuf,
    pub report: String,
    /// One for the first submission; each requested revision adds one.
    pub revision: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_fallback: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewFeedback {
    pub action_id: String,
    pub role: String,
    pub outcome: String,
    pub inspected_commit: String,
    pub report: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct State {
    pub stage: String,
    pub gate: Gate,
    pub status: Status,
    pub action_id: Option<String>,
    pub accepted_commit: String,
    pub candidate_commit: Option<String>,
    /// Route proposed by the Worker for the current candidate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_route: Option<String>,
    /// Report belonging to the current candidate, including during review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_report: Option<String>,
    pub feedback: Vec<String>,
    /// The Reviewer request that the Worker is still addressing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_feedback: Option<ReviewFeedback>,
    pub review_cycles: u32,
    pub unblock_origin: Option<Gate>,
    pub unblock_used: bool,
    pub stop_reason: Option<String>,
    #[serde(default)]
    pub approvals: Vec<Approval>,
    #[serde(default)]
    pub pending_approval: Option<PendingApproval>,
    /// Cumulative accepted transitions; never reset during correction or reset.
    #[serde(default)]
    pub stage_transitions: u32,
    /// Worker dispatches by Simon in the current stage visit. Counted when the action
    /// becomes running; cleared only when the stage advances, never by reset or resume.
    #[serde(default)]
    pub stage_attempts: u32,
    #[serde(default)]
    pub last_transition: Option<Transition>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_clarification: Option<PendingClarification>,
    /// Answers for the current stage visit; cleared when the stage advances.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clarifications: Vec<Clarification>,
    /// The worker checkout holds uncommitted, unaccepted work from a blocked or
    /// clarifying Worker of this stage visit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unfinished_work: bool,
    /// The one action the controller saw finish and then rejected for its own result: a
    /// failed exit or an unusable response. Any other failure leaves effects uncertain.
    /// Only this permits an automatic participant retry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_action: Option<String>,
    /// Previous rejected turn whose checkout is being reused. Informational only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<String>,
    /// The user's choice about agent questions; unset leaves each role's `clarification`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<bool>,
    /// The next Worker dispatch continues an existing assignment (an answer or a requested
    /// revision), so it does not spend `max_attempts`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continuing: bool,
    /// Last provider session of each role's Worker in this run.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sessions: BTreeMap<String, SessionRef>,
    /// Why this assignment continued in a fresh session instead of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_fallback: Option<String>,
    /// An operator's request to revise the submitted report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Submissions replaced by a revision, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prior_submissions: Vec<PriorSubmission>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SessionRef {
    pub adapter: String,
    pub id: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriorSubmission {
    pub revision: usize,
    pub report: String,
    pub commit: String,
}
impl State {
    pub fn new(workflow: &Workflow, baseline: String) -> Self {
        Self {
            stage: workflow.start.clone(),
            gate: Gate::Worker,
            status: Status::Ready,
            action_id: None,
            accepted_commit: baseline,
            candidate_commit: None,
            candidate_route: None,
            candidate_report: None,
            feedback: vec![],
            review_feedback: None,
            review_cycles: 0,
            unblock_origin: None,
            unblock_used: false,
            stop_reason: None,
            approvals: Vec::new(),
            pending_approval: None,
            stage_transitions: 0,
            stage_attempts: 0,
            last_transition: None,
            pending_clarification: None,
            clarifications: Vec::new(),
            unfinished_work: false,
            rejected_action: None,
            retry_of: None,
            conversation: None,
            continuing: false,
            sessions: BTreeMap::new(),
            session_fallback: None,
            revision: None,
            prior_submissions: Vec::new(),
        }
    }
    pub fn start(&mut self, action_id: String) -> Result<()> {
        ensure!(
            self.status == Status::Ready
                || (self.status == Status::Preparing
                    && self.action_id.as_deref() == Some(action_id.as_str())),
            "action can only start from ready or matching preparation"
        );
        ensure!(!action_id.trim().is_empty(), "empty action identity");
        if self.gate == Gate::Worker && !std::mem::take(&mut self.continuing) {
            self.stage_attempts = self
                .stage_attempts
                .checked_add(1)
                .context("stage attempt counter overflow")?;
        }
        self.action_id = Some(action_id);
        self.status = Status::Running;
        Ok(())
    }
    /// True when the next dispatch would be a Worker attempt beyond the stage's `max_attempts`.
    pub fn attempt_budget_exhausted(&self, stage: &Stage) -> bool {
        self.gate == Gate::Worker
            && !self.continuing
            && stage
                .max_attempts
                .is_some_and(|max| self.stage_attempts >= max)
    }
    /// The caller MUST verify Git and output mechanics before applying a complete or pass result.
    /// This pure function does not verify commits, artifacts, persistence or action isolation.
    pub fn apply(&mut self, workflow: &Workflow, response: Response) -> Result<()> {
        ensure!(
            self.status == Status::Running,
            "response requires running action"
        );
        ensure!(
            self.action_id.as_deref() == Some(response.action_id.as_str()),
            "action identity mismatch"
        );
        ensure!(
            response.question.is_none(),
            "question is only valid with outcome clarify"
        );
        let stage = workflow
            .stages
            .get(&self.stage)
            .ok_or_else(|| anyhow::anyhow!("unknown current stage"))?;
        let worker_selects = stage.worker_selects_route();
        let destination =
            if self.gate == Gate::Worker && response.outcome == "complete" && worker_selects {
                let label = response
                    .route
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("worker complete requires a declared route"))?;
                ensure!(
                    stage.routes.contains_key(label),
                    "unknown worker route {label:?}"
                );
                None
            } else if self.gate == Gate::Reviewer && response.outcome == "pass" {
                if stage.routes.is_empty() {
                    ensure!(
                        response.route.is_none(),
                        "route is not declared for this stage"
                    );
                    Some(stage.on_pass.clone())
                } else {
                    let label = if worker_selects {
                        ensure!(
                            response.route.is_none(),
                            "reviewer cannot select a worker route"
                        );
                        self.candidate_route
                            .as_ref()
                            .ok_or_else(|| anyhow::anyhow!("candidate route missing"))?
                    } else {
                        response.route.as_ref().ok_or_else(|| {
                            anyhow::anyhow!("reviewer pass requires a declared route")
                        })?
                    };
                    Some(
                        stage
                            .routes
                            .get(label)
                            .ok_or_else(|| anyhow::anyhow!("unknown route {label:?}"))?
                            .clone(),
                    )
                }
            } else {
                ensure!(
                    response.route.is_none(),
                    "route is not allowed for this action"
                );
                None
            };
        match (self.gate, response.outcome.as_str()) {
            (Gate::Worker, "complete") => {
                let commit = response
                    .candidate_commit
                    .as_deref()
                    .filter(|c| !c.trim().is_empty())
                    .ok_or_else(|| anyhow::anyhow!("worker complete requires candidate commit"))?;
                ensure!(
                    response.inspected_commit.is_none(),
                    "worker cannot report inspected commit"
                );
                // A replacement ends the correction even when it reuses the same commit.
                self.review_feedback = None;
                self.candidate_commit = Some(commit.to_owned());
                self.candidate_route = response.route.clone();
                self.candidate_report = Some(response.report.clone());
                self.unfinished_work = false;
                self.revision = None;
                self.feedback.push(response.report);
                self.unblock_used = false;
                if stage.reviewer.is_empty() {
                    let route = self.candidate_route.take();
                    let next = match &route {
                        Some(label) => stage.routes.get(label).expect("validated route"),
                        None => &stage.on_pass,
                    };
                    self.accepted_commit = self.candidate_commit.take().unwrap();
                    self.advance(workflow, next, &response.action_id, route.as_deref());
                } else {
                    self.gate = Gate::Reviewer;
                }
            }
            (Gate::Reviewer, "pass" | "changes_required" | "blocked") => {
                ensure!(
                    response.candidate_commit.is_none()
                        || (self.candidate_commit.is_some()
                            && response.candidate_commit == self.candidate_commit),
                    "reviewer cannot nominate a different candidate"
                );
                let inspected_commit = response
                    .inspected_commit
                    .filter(|commit| Some(commit) == self.candidate_commit.as_ref())
                    .context("review did not inspect candidate")?;
                if response.outcome == "changes_required" {
                    self.review_feedback = Some(ReviewFeedback {
                        action_id: response.action_id.clone(),
                        role: stage.reviewer.clone(),
                        outcome: response.outcome.clone(),
                        inspected_commit,
                        report: response.report.clone(),
                    });
                }
                self.feedback.push(response.report);
                match response.outcome.as_str() {
                    "pass" => {
                        let selected_route = if worker_selects {
                            self.candidate_route.take()
                        } else {
                            response.route.clone()
                        };
                        self.accepted_commit = self.candidate_commit.take().unwrap();
                        let next = destination.as_deref().unwrap();
                        // Do not ask for approval if no authorized transition
                        // can follow it. The reviewed checkpoint remains safe.
                        if let Some(reason) = self.transition_block_reason(workflow, next) {
                            self.status = Status::Stopped;
                            self.stop_reason = Some(reason.into());
                        } else if stage.approval_required {
                            self.pending_approval = Some(PendingApproval {
                                approval_id: uuid::Uuid::new_v4().to_string(),
                                stage: self.stage.clone(),
                                review_action: response.action_id.clone(),
                                commit: self.accepted_commit.clone(),
                                route: selected_route.clone(),
                            });
                            self.status = Status::AwaitingApproval;
                        } else {
                            self.advance(
                                workflow,
                                next,
                                &response.action_id,
                                selected_route.as_deref(),
                            );
                        }
                    }
                    "changes_required" => {
                        self.candidate_route = None;
                        self.candidate_report = None;
                        self.review_cycles += 1;
                        if self.review_cycles >= stage.max_review_cycles {
                            self.stop_reason = Some("review cycle limit reached".into());
                            self.status = Status::Stopped;
                        } else {
                            self.gate = Gate::Worker;
                            self.unblock_used = false;
                        }
                    }
                    _ => self.block(!stage.unblocker.is_empty()),
                }
            }
            (Gate::Worker, "blocked") => {
                ensure!(
                    response.candidate_commit.is_none() && response.inspected_commit.is_none(),
                    "blocked worker cannot report commits"
                );
                self.feedback.push(response.report);
                self.block(!stage.unblocker.is_empty());
            }
            (Gate::Unblocker, "retry" | "blocked") => {
                ensure!(
                    response.candidate_commit.is_none() && response.inspected_commit.is_none(),
                    "unblocker cannot report commits"
                );
                let origin = self
                    .unblock_origin
                    .ok_or_else(|| anyhow::anyhow!("missing unblock origin"))?;
                self.feedback.push(response.report);
                if response.outcome == "retry" {
                    self.gate = origin;
                    self.unblock_origin = None;
                } else {
                    self.status = Status::Stopped;
                    self.stop_reason = Some("unblocker blocked".into());
                }
            }
            _ => anyhow::bail!("invalid outcome for gate"),
        }
        self.retry_of = None;
        self.action_id = None;
        if self.status == Status::Running {
            self.status = Status::Ready;
        }
        Ok(())
    }
    /// Advance a participant stage once every assignment has submitted. The accepted
    /// checkpoint does not change.
    pub fn collect(
        &mut self,
        workflow: &Workflow,
        action_id: &str,
        submissions: Vec<Submission>,
    ) -> Result<()> {
        ensure!(
            self.status == Status::Running && self.action_id.as_deref() == Some(action_id),
            "collection requires the running action"
        );
        let stage = workflow
            .stages
            .get(&self.stage)
            .ok_or_else(|| anyhow::anyhow!("unknown current stage"))?;
        ensure!(
            !stage.participants.is_empty()
                && submissions
                    .iter()
                    .map(|s| &s.participant)
                    .eq(stage.participants.keys()),
            "every participant must submit exactly once"
        );
        let next = stage.on_pass.clone();
        let before = self.stage_transitions;
        self.gate = Gate::Worker;
        self.advance(workflow, &next, action_id, None);
        if self.stage_transitions != before {
            if let Some(transition) = self.last_transition.as_mut() {
                transition.submissions = submissions;
            }
        }
        self.action_id = None;
        Ok(())
    }
    /// Stop for a question from the current role. Nothing advances, is approved or counts as a
    /// review cycle or transition. The caller must first verify the checkout is unchanged.
    pub fn clarify(&mut self, workflow: &Workflow, response: Response) -> Result<()> {
        ensure!(
            self.status == Status::Running
                && self.action_id.as_deref() == Some(response.action_id.as_str()),
            "clarification requires the running action"
        );
        ensure!(response.outcome == "clarify", "not a clarification");
        ensure!(
            response.candidate_commit.is_none()
                && response.inspected_commit.is_none()
                && response.route.is_none(),
            "a clarification cannot report commits or a route"
        );
        let question = response.question.unwrap_or_default();
        ensure!(
            !question.trim().is_empty() && question.len() <= MAX_QUESTION_BYTES,
            "clarification question must be nonempty and at most {MAX_QUESTION_BYTES} bytes"
        );
        let stage = workflow
            .stages
            .get(&self.stage)
            .ok_or_else(|| anyhow::anyhow!("unknown current stage"))?;
        let role = match self.gate {
            Gate::Worker => &stage.worker,
            Gate::Reviewer => &stage.reviewer,
            Gate::Unblocker => &stage.unblocker,
        };
        ensure!(
            workflow
                .roles
                .get(role)
                .is_some_and(|r| self.may_ask(r.clarification)),
            "role {role:?} is not configured to ask clarifying questions"
        );
        self.pending_clarification = Some(PendingClarification {
            // Fresh OS randomness per ask: run ids are only directory names and can repeat.
            request_id: format!("clr-{}", uuid::Uuid::new_v4().simple()),
            action_id: response.action_id,
            stage: self.stage.clone(),
            gate: self.gate,
            role: role.clone(),
            visit: self.stage_transitions,
            author: role.clone(),
            question,
            report: response.report,
        });
        self.retry_of = None;
        self.status = Status::AwaitingClarification;
        self.action_id = None;
        Ok(())
    }
    /// Whether a role may ask the operator now. The run's setting overrides the workflow's.
    pub fn may_ask(&self, role_opted_in: bool) -> bool {
        self.conversation.unwrap_or(role_opted_in)
    }
    /// Record the answer to exactly the pending question and make the same role runnable again.
    pub fn answer(&mut self, request_id: &str, answer: String, at_unix: u64) -> Result<()> {
        ensure!(
            self.status == Status::AwaitingClarification,
            "run is not awaiting a clarification answer"
        );
        let pending = self
            .pending_clarification
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("pending clarification missing"))?;
        ensure!(
            pending.request_id == request_id
                && pending.stage == self.stage
                && pending.gate == self.gate
                && pending.visit == self.stage_transitions,
            "request id does not match the pending clarification"
        );
        ensure!(
            !answer.trim().is_empty() && answer.len() <= MAX_ANSWER_BYTES,
            "answer must be nonempty and at most {MAX_ANSWER_BYTES} bytes"
        );
        let p = self.pending_clarification.take().unwrap();
        self.clarifications.push(Clarification {
            request_id: p.request_id,
            action_id: p.action_id,
            stage: p.stage,
            gate: p.gate,
            role: p.role,
            visit: p.visit,
            question: p.question,
            report: p.report,
            answer,
            answered_at_unix: at_unix,
        });
        self.continuing = self.gate == Gate::Worker;
        self.status = Status::Ready;
        Ok(())
    }
    /// Record an explicit approval of the exact reviewed checkpoint and continue the frozen route.
    pub fn approve(
        &mut self,
        workflow: &Workflow,
        commit: &str,
        digest: &str,
        approval_id: &str,
        approved_at_unix: u64,
        note: Option<String>,
    ) -> Result<()> {
        ensure!(
            self.status == Status::ApprovalChecking,
            "approval is not being checked"
        );
        let pending = self
            .pending_approval
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("pending approval identity missing"))?;
        ensure!(
            pending.approval_id == approval_id
                && pending.stage == self.stage
                && pending.commit == commit,
            "approval identity does not match pending review"
        );
        ensure!(
            self.accepted_commit == commit,
            "approval commit does not match accepted checkpoint"
        );
        ensure!(!digest.is_empty(), "approval requires workflow identity");
        let stage = workflow
            .stages
            .get(&self.stage)
            .ok_or_else(|| anyhow::anyhow!("unknown current stage"))?;
        ensure!(
            stage.approval_required,
            "current stage does not require approval"
        );
        let next = if stage.routes.is_empty() {
            ensure!(pending.route.is_none(), "unexpected pending route");
            stage.on_pass.clone()
        } else {
            let route = pending
                .route
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("pending route missing"))?;
            stage
                .routes
                .get(route)
                .ok_or_else(|| anyhow::anyhow!("pending route is not declared"))?
                .clone()
        };
        let review_action = pending.review_action.clone();
        let route = pending.route.clone();
        self.approvals.push(Approval {
            approval_id: pending.approval_id.clone(),
            review_action: pending.review_action.clone(),
            stage: self.stage.clone(),
            commit: commit.to_owned(),
            snapshot_digest: digest.to_owned(),
            approved_at_unix,
            note,
        });
        self.pending_approval = None;
        self.advance(workflow, &next, &review_action, route.as_deref());
        Ok(())
    }
    /// Check identically before requesting approval and before dispatching.
    pub(crate) fn transition_block_reason(
        &self,
        workflow: &Workflow,
        next: &str,
    ) -> Option<&'static str> {
        if workflow
            .max_stage_transitions
            .is_some_and(|max| self.stage_transitions >= max)
        {
            return Some("workflow stage transition limit reached");
        }
        let Some(count) = self.stage_transitions.checked_add(1) else {
            return Some("workflow stage transition counter overflow");
        };
        // A nonterminal stage cannot ever finish if entering it uses the last
        // available transition. Stop at its predecessor before dispatching any
        // more work or external side effects. Completion may use the last one.
        if next != "complete"
            && workflow
                .max_stage_transitions
                .is_some_and(|max| count >= max)
        {
            return Some("workflow stage transition limit reached");
        }
        None
    }
    fn advance(
        &mut self,
        workflow: &Workflow,
        next: &str,
        review_action: &str,
        route: Option<&str>,
    ) {
        if let Some(reason) = self.transition_block_reason(workflow, next) {
            self.status = Status::Stopped;
            self.stop_reason = Some(reason.into());
            return;
        }
        self.stage_transitions += 1; // overflow checked by transition_block_reason
        self.last_transition = Some(Transition {
            from_stage: self.stage.clone(),
            to_stage: next.to_owned(),
            reviewed_commit: self.accepted_commit.clone(),
            review_action: review_action.to_owned(),
            selected_route: route.map(str::to_owned),
            report: self.candidate_report.take(),
            submissions: Vec::new(),
            review_report: if self.gate == Gate::Reviewer {
                self.feedback.last().cloned()
            } else {
                None
            },
        });
        if next == "complete" {
            self.status = Status::Complete;
        } else {
            self.stage = next.to_owned();
            self.gate = Gate::Worker;
            self.review_cycles = 0;
            self.stage_attempts = 0;
            self.feedback.clear();
            self.clarifications.clear();
            self.session_fallback = None;
            self.prior_submissions.clear();
            self.unblock_used = false;
            self.status = Status::Ready;
        }
    }
    fn block(&mut self, has_unblocker: bool) {
        if !has_unblocker {
            self.status = Status::Stopped;
            self.stop_reason = Some("action blocked; no unblocker configured".into());
        } else if self.unblock_used {
            self.status = Status::Stopped;
            self.stop_reason = Some("repeated block after retry".into());
        } else {
            self.unblock_used = true;
            self.unblock_origin = Some(self.gate);
            self.gate = Gate::Unblocker;
        }
    }
}
