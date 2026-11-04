//! `perfy mark start|stop <label> [--pipe <name>]`: stores a mark with the caller's SID (ipc.md §6.2).

use super::{endpoint, request, usage};
use perfy_wire::ui::{Mark, MarkAction, MarkLabel, Reply, Request};
use std::process::ExitCode;

/// What the command line asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkArgs {
    pub action: MarkAction,
    pub label: MarkLabel,
    pub pipe: Option<String>,
}

/// Parses `start|stop <label> [--pipe <name>]`.
pub fn parse(args: &[String]) -> Result<MarkArgs, String> {
    let mut action = None;
    let mut label = None;
    let mut pipe = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--pipe" if pipe.is_none() => {
                pipe = Some(it.next().ok_or("--pipe needs a pipe name")?.clone());
            }
            "start" | "stop" if action.is_none() => {
                action = Some(if a == "start" {
                    MarkAction::Start
                } else {
                    MarkAction::Stop
                });
            }
            other if action.is_some() && label.is_none() && !other.starts_with("--") => {
                label = Some(MarkLabel::new(other).map_err(|e| e.to_string())?);
            }
            other => return Err(format!("unexpected argument {other:?}")),
        }
    }
    Ok(MarkArgs {
        action: action.ok_or("start or stop is required")?,
        label: label.ok_or("a label is required")?,
        pipe,
    })
}

pub fn main(args: &[String]) -> ExitCode {
    let args = match parse(args) {
        Ok(a) => a,
        Err(e) => return usage("mark", &e),
    };
    let endpoint = match endpoint(args.pipe.as_deref()) {
        Ok(e) => e,
        Err(e) => return usage("mark", &e),
    };
    let what = match args.action {
        MarkAction::Start => "start",
        MarkAction::Stop => "stop",
    };
    match request(
        &endpoint,
        Request::Mark(Mark {
            action: args.action,
            label: args.label.clone(),
            run: None,
            root: None,
            workload: None,
        }),
    ) {
        Ok(Reply::Ack) => {
            println!("perfy mark: {what} of {:?} stored", args.label.as_str());
            ExitCode::SUCCESS
        }
        Ok(_) => {
            eprintln!("perfy mark: unexpected reply");
            ExitCode::FAILURE
        }
        Err(e) => {
            eprintln!("perfy mark: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn start_and_stop_take_one_label_and_an_optional_pipe() {
        let a = parse(&args("start bench --pipe perfy-test-x")).expect("valid");
        assert_eq!(a.action, MarkAction::Start);
        assert_eq!(a.label.as_str(), "bench");
        assert_eq!(a.pipe.as_deref(), Some("perfy-test-x"));
        assert_eq!(
            parse(&args("stop bench")).expect("valid").action,
            MarkAction::Stop
        );
        for bad in [
            "",
            "start",
            "bench",
            "start a b",
            "start a;b",
            "begin a",
            "start --pipe",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad:?}");
        }
    }
}
