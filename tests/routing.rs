use simon_says::{
    routing::{Gate, Response, State, Status},
    Workflow,
};
use std::{fs, path::Path};
fn setup() -> (Workflow, State) {
    let t = fs::read_to_string("examples/basic/workflow.toml").unwrap();
    let (w, _) = Workflow::parse_and_validate(&t, Path::new("examples/basic")).unwrap();
    let s = State::new(&w, "baseline".into());
    (w, s)
}
fn act(
    s: &mut State,
    w: &Workflow,
    outcome: &str,
    candidate: Option<&str>,
    inspected: Option<&str>,
) {
    s.start("id".into()).unwrap();
    s.apply(
        w,
        Response {
            action_id: "id".into(),
            outcome: outcome.into(),
            report: "full feedback".into(),
            candidate_commit: candidate.map(str::to_string),
            inspected_commit: inspected.map(str::to_string),
            route: None,
            question: None,
        },
    )
    .unwrap();
}
#[test]
fn pass_and_correction_route_to_same_stage_and_preserve_feedback() {
    let (w, mut s) = setup();
    act(&mut s, &w, "complete", Some("c1"), None);
    act(&mut s, &w, "changes_required", None, Some("c1"));
    assert_eq!(s.gate, Gate::Worker);
    assert_eq!(s.stage, "validate");
    assert_eq!(s.accepted_commit, "baseline");
    assert_eq!(s.candidate_commit.as_deref(), Some("c1"));
    assert_eq!(s.feedback.len(), 2);
    act(&mut s, &w, "complete", Some("c2"), None);
    act(&mut s, &w, "pass", None, Some("c2"));
    assert_eq!(s.stage, "report");
    assert_eq!(s.accepted_commit, "c2");
    act(&mut s, &w, "complete", Some("c3"), None);
    act(&mut s, &w, "pass", None, Some("c3"));
    assert_eq!(s.status, Status::Complete);
}

#[test]
fn handoff_uses_the_accepted_workers_report_not_old_feedback_or_review() {
    let (w, mut s) = setup();
    for (action, outcome, report, candidate, inspected) in [
        ("worker-1", "complete", "old result", Some("c1"), None),
        (
            "review-1",
            "changes_required",
            "please fix",
            None,
            Some("c1"),
        ),
        ("worker-2", "complete", "corrected result", Some("c2"), None),
        ("review-2", "pass", "review passed", None, Some("c2")),
    ] {
        s.start(action.into()).unwrap();
        s.apply(
            &w,
            Response {
                action_id: action.into(),
                outcome: outcome.into(),
                report: report.into(),
                candidate_commit: candidate.map(str::to_string),
                inspected_commit: inspected.map(str::to_string),
                route: None,
                question: None,
            },
        )
        .unwrap();
    }
    assert_eq!(
        s.last_transition.unwrap().report.as_deref(),
        Some("corrected result")
    );
}
#[test]
fn correction_survives_unblocking_and_restart_until_the_worker_resubmits() {
    let (w, mut s) = setup();
    for (id, report) in [("review-1", "fix the heading"), ("review-2", "")] {
        act(&mut s, &w, "complete", Some("same"), None);
        assert!(s.review_feedback.is_none());
        s.start(id.into()).unwrap();
        s.apply(
            &w,
            Response {
                action_id: id.into(),
                outcome: "changes_required".into(),
                inspected_commit: Some("same".into()),
                report: report.into(),
                candidate_commit: None,
                route: None,
                question: None,
            },
        )
        .unwrap();
        act(&mut s, &w, "blocked", None, None);
        act(&mut s, &w, "retry", None, None);
        s = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        let review = s.review_feedback.as_ref().unwrap();
        assert_eq!(review.action_id, id);
        assert_eq!(review.report, report);
        assert_eq!(s.feedback.last().unwrap(), "full feedback");
    }
    act(&mut s, &w, "complete", Some("same"), None);
    act(&mut s, &w, "pass", None, Some("same"));
    assert!(s.review_feedback.is_none());
    assert_eq!(s.stage, "report");
}

#[test]
fn bounded_unblock_retries_origin_and_stops_on_second_block() {
    let (w, mut s) = setup();
    act(&mut s, &w, "blocked", None, None);
    assert_eq!(s.gate, Gate::Unblocker);
    assert_eq!(s.unblock_origin, Some(Gate::Worker));
    act(&mut s, &w, "retry", None, None);
    assert_eq!(s.gate, Gate::Worker);
    act(&mut s, &w, "blocked", None, None);
    assert_eq!(s.status, Status::Stopped);
}
#[test]
fn blocked_action_without_unblocker_stops_with_its_report() {
    let (mut w, mut s) = setup();
    w.stages.get_mut("validate").unwrap().unblocker.clear();
    act(&mut s, &w, "blocked", None, None);
    assert_eq!(s.status, Status::Stopped);
    assert_eq!(
        s.stop_reason.as_deref(),
        Some("action blocked; no unblocker configured")
    );
    assert_eq!(s.feedback, vec!["full feedback"]);
    assert_eq!(s.accepted_commit, "baseline");
}
#[test]
fn reviewer_block_retries_same_candidate() {
    let (w, mut s) = setup();
    act(&mut s, &w, "complete", Some("candidate"), None);
    act(&mut s, &w, "blocked", None, Some("candidate"));
    act(&mut s, &w, "retry", None, None);
    assert_eq!(s.gate, Gate::Reviewer);
    assert_eq!(s.candidate_commit.as_deref(), Some("candidate"));
}
#[test]
fn invalid_identity_and_wrong_inspected_commit_cannot_advance() {
    let (w, mut s) = setup();
    s.start("expected".into()).unwrap();
    let r = Response {
        action_id: "wrong".into(),
        outcome: "complete".into(),
        report: "x".into(),
        candidate_commit: Some("c".into()),
        inspected_commit: None,
        route: None,
        question: None,
    };
    assert!(s.apply(&w, r).is_err());
    assert_eq!(s.status, Status::Running);
    s.apply(
        &w,
        Response {
            action_id: "expected".into(),
            outcome: "complete".into(),
            report: "x".into(),
            candidate_commit: Some("c".into()),
            inspected_commit: None,
            route: None,
            question: None,
        },
    )
    .unwrap();
    s.start("review".into()).unwrap();
    assert!(s
        .apply(
            &w,
            Response {
                action_id: "review".into(),
                outcome: "pass".into(),
                report: "x".into(),
                candidate_commit: None,
                inspected_commit: Some("different".into()),
                route: None,
                question: None,
            }
        )
        .is_err());
    assert_eq!(s.accepted_commit, "baseline");
}
#[test]
fn correction_limit_stops() {
    let (w, mut s) = setup();
    for n in 0..3 {
        let c = format!("c{n}");
        act(&mut s, &w, "complete", Some(&c), None);
        act(&mut s, &w, "changes_required", None, Some(&c));
    }
    assert_eq!(s.status, Status::Stopped);
    assert_eq!(s.review_cycles, 3);
}

fn dynamic() -> (Workflow, State) {
    let t = fs::read_to_string("examples/basic/workflow.toml")
        .unwrap()
        .replace(
            "start = \"validate\"",
            "start = \"validate\"\nmax_stage_transitions = 3",
        )
        .replace(
            "on_pass = \"report\"",
            "on_pass = \"report\"\nroutes = { issues = \"report\", clean = \"complete\" }",
        )
        .replace("on_pass = \"complete\"", "on_pass = \"validate\"");
    let (w, _) = Workflow::parse_and_validate(&t, Path::new("examples/basic")).unwrap();
    let s = State::new(&w, "baseline".into());
    (w, s)
}

fn review_route(
    s: &mut State,
    w: &Workflow,
    candidate: &str,
    route: Option<&str>,
) -> anyhow::Result<()> {
    s.start("review".into())?;
    s.apply(
        w,
        Response {
            action_id: "review".into(),
            outcome: "pass".into(),
            report: "reviewed".into(),
            candidate_commit: None,
            inspected_commit: Some(candidate.into()),
            route: route.map(str::to_owned),
            question: None,
        },
    )
}

#[test]
fn dynamic_routes_require_exact_reviewed_candidate_and_declared_label() {
    let (w, mut s) = dynamic();
    act(&mut s, &w, "complete", Some("issue-commit"), None);
    assert!(review_route(&mut s, &w, "issue-commit", None).is_err());
    assert_eq!(s.status, Status::Running);
    for route in ["unknown", "../report", "report"] {
        assert!(s
            .apply(
                &w,
                Response {
                    action_id: "review".into(),
                    outcome: "pass".into(),
                    report: "reviewed".into(),
                    candidate_commit: None,
                    inspected_commit: Some("issue-commit".into()),
                    route: Some(route.into()),
                    question: None,
                }
            )
            .is_err());
    }
    assert_eq!(s.accepted_commit, "baseline");
    s.apply(
        &w,
        Response {
            action_id: "review".into(),
            outcome: "pass".into(),
            report: "reviewed".into(),
            candidate_commit: None,
            inspected_commit: Some("issue-commit".into()),
            route: Some("issues".into()),
            question: None,
        },
    )
    .unwrap();
    assert_eq!(s.stage, "report");
    assert_eq!(s.stage_transitions, 1);
    let prev = s.last_transition.unwrap();
    assert_eq!(prev.reviewed_commit, "issue-commit");
    assert_eq!(prev.selected_route.as_deref(), Some("issues"));
    assert_eq!(prev.from_stage, "validate");
    assert_eq!(prev.to_stage, "report");
}

#[test]
fn cycle_budget_survives_serialization_and_stops_without_another_transition() {
    let (w, mut s) = dynamic();
    act(&mut s, &w, "complete", Some("c1"), None);
    review_route(&mut s, &w, "c1", Some("issues")).unwrap();
    act(&mut s, &w, "complete", Some("c2"), None);
    act(&mut s, &w, "pass", None, Some("c2"));
    s = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    act(&mut s, &w, "complete", Some("c3"), None);
    review_route(&mut s, &w, "c3", Some("issues")).unwrap();
    assert_eq!(s.status, Status::Stopped);
    assert_eq!(
        s.stop_reason.as_deref(),
        Some("workflow stage transition limit reached")
    );
    assert_eq!(s.stage_transitions, 2);
    assert_eq!(s.accepted_commit, "c3");
    assert_eq!(s.stage, "validate");
    assert!(s.start("extra".into()).is_err());
}

#[test]
fn last_transition_can_complete_but_cannot_dispatch_another_stage() {
    let (mut w, mut s) = dynamic();
    w.max_stage_transitions = Some(1);
    act(&mut s, &w, "complete", Some("clean"), None);
    review_route(&mut s, &w, "clean", Some("clean")).unwrap();
    assert_eq!(s.status, Status::Complete);
    assert_eq!(s.stage_transitions, 1);
    let mut s = State::new(&w, "baseline".into());
    act(&mut s, &w, "complete", Some("issues"), None);
    review_route(&mut s, &w, "issues", Some("issues")).unwrap();
    assert_eq!(s.status, Status::Stopped);
    assert_eq!(s.stage_transitions, 0);
    assert_eq!(s.stage, "validate");
    let mut s = State::new(&w, "baseline".into());
    w.stages.get_mut("validate").unwrap().approval_required = true;
    act(&mut s, &w, "complete", Some("issues-approval"), None);
    review_route(&mut s, &w, "issues-approval", Some("issues")).unwrap();
    assert_eq!(s.status, Status::Stopped);
    assert!(s.pending_approval.is_none());
    assert_eq!(s.action_id, None);
    assert_eq!(s.accepted_commit, "issues-approval");
    assert_eq!(s.stage, "validate");
    assert_eq!(s.stage_transitions, 0);
    assert!(s.start("extra".into()).is_err());

    let mut s = State::new(&w, "baseline".into());
    act(&mut s, &w, "complete", Some("clean-approval"), None);
    review_route(&mut s, &w, "clean-approval", Some("clean")).unwrap();
    assert_eq!(s.status, Status::AwaitingApproval);
    let id = s.pending_approval.as_ref().unwrap().approval_id.clone();
    s.status = Status::ApprovalChecking;
    s.approve(&w, "clean-approval", "digest", &id, 3, None)
        .unwrap();
    assert_eq!(s.status, Status::Complete);
    assert_eq!(s.stage_transitions, 1);
}

#[test]
fn approval_preserves_and_dispatches_reviewed_route_after_restart() {
    let (mut w, mut s) = dynamic();
    w.stages.get_mut("validate").unwrap().approval_required = true;
    act(&mut s, &w, "complete", Some("c1"), None);
    review_route(&mut s, &w, "c1", Some("issues")).unwrap();
    assert_eq!(s.status, Status::AwaitingApproval);
    let approval_id = s.pending_approval.as_ref().unwrap().approval_id.clone();
    s = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    s.status = Status::ApprovalChecking;
    s.approve(&w, "c1", "digest", &approval_id, 1, None)
        .unwrap();
    assert_eq!(s.stage, "report");
    assert_eq!(
        s.last_transition.unwrap().selected_route.as_deref(),
        Some("issues")
    );
}

#[test]
fn worker_and_nonpass_reviewer_cannot_select_route() {
    let (w, mut s) = dynamic();
    s.start("id".into()).unwrap();
    assert!(s
        .apply(
            &w,
            Response {
                action_id: "id".into(),
                outcome: "complete".into(),
                report: "x".into(),
                candidate_commit: Some("c1".into()),
                inspected_commit: None,
                route: Some("clean".into()),
                question: None,
            }
        )
        .is_err());
    assert_eq!(s.candidate_commit, None);
    s.apply(
        &w,
        Response {
            action_id: "id".into(),
            outcome: "complete".into(),
            report: "x".into(),
            candidate_commit: Some("c1".into()),
            inspected_commit: None,
            route: None,
            question: None,
        },
    )
    .unwrap();
    s.start("review".into()).unwrap();
    assert!(s
        .apply(
            &w,
            Response {
                action_id: "review".into(),
                outcome: "changes_required".into(),
                report: "x".into(),
                candidate_commit: None,
                inspected_commit: Some("c1".into()),
                route: Some("clean".into()),
                question: None,
            }
        )
        .is_err());
}

#[test]
fn worker_selected_route_is_bound_to_reviewed_candidate_and_survives_restart() {
    let (mut w, mut s) = dynamic();
    w.stages.get_mut("validate").unwrap().route_selector = Some("worker".into());
    s.start("worker".into()).unwrap();
    let mut response = Response {
        action_id: "worker".into(),
        outcome: "complete".into(),
        report: "issue".into(),
        candidate_commit: Some("candidate".into()),
        inspected_commit: None,
        route: None,
        question: None,
    };
    assert!(s.apply(&w, response.clone()).is_err());
    response.route = Some("unapproved".into());
    assert!(s.apply(&w, response.clone()).is_err());
    response.route = Some("issues".into());
    s.apply(&w, response).unwrap();
    s = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
    assert_eq!(s.candidate_route.as_deref(), Some("issues"));
    s.start("review".into()).unwrap();
    let mut review = Response {
        action_id: "review".into(),
        outcome: "pass".into(),
        report: "reviewed".into(),
        candidate_commit: None,
        inspected_commit: Some("wrong".into()),
        route: None,
        question: None,
    };
    assert!(s.apply(&w, review.clone()).is_err());
    review.inspected_commit = Some("candidate".into());
    review.route = Some("clean".into());
    assert!(s.apply(&w, review.clone()).is_err());
    review.route = None;
    s.apply(&w, review).unwrap();
    assert_eq!(s.stage, "report");
    assert_eq!(
        s.last_transition.unwrap().selected_route.as_deref(),
        Some("issues")
    );
}

#[test]
fn rejected_candidate_cannot_reuse_its_route() {
    let (mut w, mut s) = dynamic();
    w.stages.get_mut("validate").unwrap().route_selector = Some("worker".into());
    s.start("worker".into()).unwrap();
    s.apply(
        &w,
        Response {
            action_id: "worker".into(),
            outcome: "complete".into(),
            report: "issue".into(),
            candidate_commit: Some("c1".into()),
            inspected_commit: None,
            route: Some("issues".into()),
            question: None,
        },
    )
    .unwrap();
    s.start("review".into()).unwrap();
    s.apply(
        &w,
        Response {
            action_id: "review".into(),
            outcome: "changes_required".into(),
            report: "revise".into(),
            candidate_commit: None,
            inspected_commit: Some("c1".into()),
            route: None,
            question: None,
        },
    )
    .unwrap();
    assert!(s.candidate_route.is_none());
    s.start("correct".into()).unwrap();
    assert!(s
        .apply(
            &w,
            Response {
                action_id: "correct".into(),
                outcome: "complete".into(),
                report: "fixed".into(),
                candidate_commit: Some("c2".into()),
                inspected_commit: None,
                route: None,
                question: None,
            }
        )
        .is_err());
}

#[test]
fn response_accepts_nonempty_structured_report_as_opaque_feedback() {
    let response: Response = serde_json::from_value(serde_json::json!({
        "action_id": "action-1", "outcome": "complete",
        "report": {"finding": "example", "details": {"count": 2}},
        "candidate_commit": "candidate", "inspected_commit": null
    }))
    .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&response.report).unwrap(),
        serde_json::json!({"finding": "example", "details": {"count": 2}})
    );
    for invalid in [
        serde_json::json!({}),
        serde_json::json!([]),
        serde_json::json!(null),
        serde_json::json!(42),
    ] {
        let input = serde_json::json!({"action_id":"a", "outcome":"blocked", "report":invalid,
            "candidate_commit":null, "inspected_commit":null});
        assert!(serde_json::from_value::<Response>(input).is_err());
    }
}

#[test]
fn reviewer_may_echo_but_not_replace_the_exact_candidate() {
    let (w, mut s) = dynamic();
    act(&mut s, &w, "complete", Some("candidate"), None);
    s.start("review".into()).unwrap();
    let mut response = Response {
        action_id: "review".into(),
        outcome: "pass".into(),
        report: "reviewed".into(),
        candidate_commit: Some("other".into()),
        inspected_commit: Some("candidate".into()),
        route: Some("issues".into()),
        question: None,
    };
    assert!(s.apply(&w, response.clone()).is_err());
    response.candidate_commit = Some("candidate".into());
    s.apply(&w, response).unwrap();
    assert_eq!(s.stage, "report");
}
