//! Version-matched Markdown that can be read without a project or checkout.
use anyhow::{bail, Context, Result};

const AUTHORING: &str = include_str!("../docs/implementation/authoring-guide.md");
const RECOVERY: &str = include_str!("../docs/design/recovery.md");
const QUESTIONS: &str = include_str!("../docs/design/clarification.md");

// The first column is the CLI path, the second is an existing Markdown heading.
const SECTIONS: &[(&str, &str)] = &[
    ("authoring", "From a request to a workflow"),
    ("authoring example", "One Worker from start to finish"),
    ("authoring patterns", "Choose a pattern"),
    ("authoring roles", "Template reference"),
    ("authoring routes", "Route to another stage"),
    ("authoring participants", "Independent participants"),
    ("authoring responses", "Action responses"),
    ("authoring gates", "Command role example"),
    ("authoring inputs", "Project files and run context"),
    ("authoring attempts", "Limit Worker dispatches per stage"),
    ("authoring sessions", "Provider sessions and process limits"),
    ("testing", "Before handing it back"),
    ("testing", "Preflight and scenario tests"),
    ("testing", "Run a workflow against scripted agents"),
    ("conversation", "Conversation, sessions and revision"),
    ("approval", "Clarification and approval"),
    ("approval", "Submission approval"),
    ("continuation", "Continue from a parent run"),
    ("recovery", "Adopt a legacy Reviewer"),
    ("recovery", "Adopt a completed Worker"),
];

fn section<'a>(doc: &'a str, heading: &str) -> Result<&'a str> {
    doc.split("\n## ")
        .find_map(|part| {
            let (title, _) = part.split_once('\n')?;
            (title == heading).then_some(part.trim_end())
        })
        .with_context(|| format!("missing embedded guide section '{heading}'"))
}

// Cross-references to other parts of the manual should work in a terminal.
fn links(mut text: String) -> String {
    text = text.replace("](../implementation/authoring-guide.md#", "](#");
    for (path, heading) in SECTIONS {
        let anchor = heading.to_lowercase().replace(',', "").replace(' ', "-");
        text = text.replace(
            &format!("](#{anchor})"),
            &format!("] (`simon-says guide {path}`)"),
        );
    }
    for (link, path) in [
        ("../design/agent-coordination.md", "fanout"),
        ("../design/clarification.md", "conversation"),
        ("../design/clarification.md#authoring", "conversation"),
        ("../design/continuation.md", "continuation"),
        ("../design/recovery.md", "recovery"),
        ("continuation.md", "continuation"),
        (
            "../implementation/authoring-guide.md",
            "authoring responses",
        ),
    ] {
        text = text.replace(
            &format!("]({link})"),
            &format!("] (`simon-says guide {path}`)"),
        );
    }
    let release = concat!(
        env!("CARGO_PKG_REPOSITORY"),
        "/blob/v",
        env!("CARGO_PKG_VERSION")
    );
    text.replace("](../../examples/", &format!("]({release}/examples/"))
        .replace(
            "](acceptance.md)",
            &format!("]({release}/docs/implementation/acceptance.md)"),
        )
}

pub fn print(topic: Option<&str>, subtopic: Option<&str>) -> Result<()> {
    let path = match (topic, subtopic) {
        (None, None) => String::new(),
        (Some(name), None) => name.to_owned(),
        (Some("authoring"), Some(name)) => format!("authoring {name}"),
        _ => bail!("only authoring has subtopics. Run `simon-says guide` for the index"),
    };
    let mut page = String::new();
    match path.as_str() {
        "" => page.push_str(include_str!("../docs/guide.md")),
        "authoring" => {
            page.push_str("## Authoring a workflow\n\n| Command | Reference |\n| --- | --- |\n");
            for (key, heading) in SECTIONS {
                if key.starts_with("authoring ") {
                    page.push_str(&format!("| `simon-says guide {key}` | {heading} |\n"));
                }
            }
            page.push_str("\nSee `simon-says guide testing` before handing back the workflow.\n");
        }
        "execution" => {
            let run = section(
                include_str!("../docs/getting-started.md"),
                "Run your own workflow",
            )?;
            let watch = section(RECOVERY, "Watch and trace")?;
            page = format!("## {run}\n\n## {watch}");
        }
        "recovery" => page.push_str(RECOVERY),
        "fanout" => page.push_str(include_str!("../docs/design/agent-coordination.md")),
        "continuation" => page.push_str(include_str!("../docs/design/continuation.md")),
        _ => (),
    }
    for (key, heading) in SECTIONS {
        if *key == path {
            page.push_str(&format!("\n## {}\n", section(AUTHORING, heading)?));
        }
    }
    if path == "conversation" {
        page.push_str(&format!(
            "\n## {}\n",
            section(QUESTIONS, "CLI/JSON contract")?
        ));
        page.push_str(&format!("\n## {}\n", section(QUESTIONS, "Authoring")?));
    }
    if page.is_empty() {
        let index = if subtopic.is_some() {
            "guide authoring"
        } else {
            "guide"
        };
        bail!("unknown guide path '{path}'. Run `simon-says {index}` for the index");
    }
    println!(
        "# Simon Says {}\n\n{}",
        env!("CARGO_PKG_VERSION"),
        links(page).trim()
    );
    Ok(())
}
