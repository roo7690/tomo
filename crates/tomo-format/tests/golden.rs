//! Golden tests for every example in AGENTS.md §6, plus round-trip tests
//! (parse → serialize gives the same text).

use tomo_format::{
    AGENT_INSTRUCTION, BlockSettings, BlockTitle, Event, Task, TaskSettings, description,
    parse_line,
};

const AGENTS_MD: &str = include_str!("../../../AGENTS.md");

/// Canonical lines that must round-trip byte for byte.
const CANONICAL: &[&str] = &[
    "tomo:",
    "tomo: work=50 short=10 long=20 rounds=4",
    "tomo: est=2 block=\"Deep work\"",
    "tomo: work=25",
    "tomo: est=3 block=Admin done=2",
    "tomo: est=1 block=\"Écriture\" color=red x_1=\"a b\"",
    "tomo: block=\"\"",
];

#[test]
fn canonical_lines_round_trip() {
    for &text in CANONICAL {
        let parsed = parse_line(text).unwrap_or_else(|| panic!("not parsed: {text}"));
        assert!(parsed.issues.is_empty(), "{text}: {:?}", parsed.issues);
        assert_eq!(parsed.line.to_string(), text);
    }
}

#[test]
fn off_format_lines_keep_their_data() {
    for text in [
        "tomo: work=50 oops",
        "tomo: = x= =y",
        "tomo: block=a\"b est=2",
    ] {
        let parsed = parse_line(text).unwrap();
        assert!(parsed.is_off_format(), "{text}");
        assert_eq!(parsed.line.to_string(), text);
    }
}

#[test]
fn spec_event_example() {
    let event = Event::read(
        "Project · Block name",
        "tomo: work=50 short=10 long=20 rounds=4",
    );
    let Event::Block(block) = event else {
        panic!("expected a block");
    };
    assert_eq!(
        block.title,
        BlockTitle {
            project: Some("Project".into()),
            name: "Block name".into(),
        }
    );
    assert_eq!(
        block.settings,
        BlockSettings {
            work: Some(50),
            short: Some(10),
            long: Some(20),
            rounds: Some(4),
        }
    );
    assert!(block.issues.is_empty());
}

#[test]
fn spec_hyphen_separator() {
    let Event::Block(block) = Event::read("Project - Block name", "tomo:") else {
        panic!("expected a block");
    };
    assert_eq!(block.title.project.as_deref(), Some("Project"));
    assert_eq!(block.title.name, "Block name");
    assert_eq!(block.settings, BlockSettings::default());
}

#[test]
fn spec_meeting() {
    assert_eq!(
        Event::read("Standup", "Daily standup, room 2"),
        Event::Meeting
    );
}

#[test]
fn spec_task_example() {
    let task = Task::read("tomo: est=2 block=\"Deep work\"");
    assert_eq!(
        task.settings,
        TaskSettings {
            est: Some(2),
            block: Some("Deep work".into()),
            done: None,
        }
    );
    assert!(task.issues.is_empty());
}

#[test]
fn description_round_trip_is_identity() {
    for desc in [
        "tomo: work=50 short=10 long=20 rounds=4\nAgenda:\n- item\n",
        "tomo: est=2 block=\"Deep work\"\r\nNotes\r\n",
        "\n\ntomo: est=1\nx",
    ] {
        let line = description::read(desc).unwrap().line;
        assert_eq!(description::write(desc, &line), desc);
    }
}

#[test]
fn agent_instruction_matches_agents_md() {
    let section = AGENTS_MD.split("### 6.4").nth(1).expect("AGENTS.md §6.4");
    let block = section
        .split("```")
        .nth(1)
        .expect("code block in §6.4")
        .trim_matches('\n');
    assert_eq!(AGENT_INSTRUCTION, block);
}

#[test]
fn agent_instruction_examples_parse_cleanly() {
    let lines: Vec<_> = AGENT_INSTRUCTION
        .lines()
        .filter_map(|l| parse_line(l).map(|p| (l.trim(), p)))
        .collect();
    assert_eq!(lines.len(), 2);
    for (text, parsed) in lines {
        assert!(parsed.issues.is_empty(), "{text}: {:?}", parsed.issues);
        assert_eq!(parsed.line.to_string(), text);
    }
}
