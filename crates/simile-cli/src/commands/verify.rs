use std::collections::BTreeMap;

use anstyle::{AnsiColor, Effects, Style};
use simile_core::{Context, Error as CoreError, ops};

use crate::cli::{OutputFormat, VerifyArgs};
use crate::commands::Status;
use crate::error::Result;
use crate::terminal::Terminal;

const HEADING: Style = AnsiColor::Green.on_default().effects(Effects::BOLD);
const SUCCESS: Style = AnsiColor::Green.on_default();
const WARNING: Style = AnsiColor::Yellow.on_default();
const FAILURE: Style = AnsiColor::Red.on_default();
const MUTED: Style = AnsiColor::BrightBlack.on_default();

pub fn execute(arguments: VerifyArgs, ctx: &Context, terminal: &Terminal) -> Result<Status> {
    let report = ops::verify(
        ctx,
        &ops::VerifyRequest {
            service: arguments.service,
            against: arguments.against,
            suites: arguments.suite,
            headers: parse_headers(&arguments.header)?,
            timeout_seconds: arguments.timeout,
            report: arguments.report.clone(),
        },
    )?;
    match terminal.output() {
        OutputFormat::Json => terminal.json(&report)?,
        OutputFormat::Human => render(&report, arguments.report.as_deref(), terminal)?,
    }
    Ok(if report.equivalent == report.total {
        Status::Success
    } else {
        Status::Failure
    })
}

fn parse_headers(values: &[String]) -> Result<BTreeMap<String, String>> {
    let mut headers = BTreeMap::new();
    for assignment in values {
        let Some((name, value)) = assignment.split_once('=') else {
            return Err(CoreError::InvalidVerificationHeader {
                name: "--header".to_owned(),
            }
            .into());
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(CoreError::InvalidVerificationHeader {
                name: "--header".to_owned(),
            }
            .into());
        }
        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
    Ok(headers)
}

fn render(
    report: &ops::VerificationReport,
    report_path: Option<&std::path::Path>,
    terminal: &Terminal,
) -> Result<()> {
    terminal.line(format_args!(
        "{HEADING}Verification{HEADING:#} {} equivalent · {} provider drift · {} Simile divergence · {} inconclusive",
        report.equivalent,
        report.provider_drift,
        report.simile_divergence,
        report.inconclusive
    ))?;
    terminal.line(format_args!(
        "{MUTED}{} {} against {}{MUTED:#}",
        report.service, report.service_version, report.reference
    ))?;
    for case in &report.cases {
        let (symbol, style) = match case.classification {
            ops::VerificationClassification::Equivalent => ("✓", SUCCESS),
            ops::VerificationClassification::ProviderDrift => ("△", WARNING),
            ops::VerificationClassification::SimileDivergence => ("✗", FAILURE),
            ops::VerificationClassification::Inconclusive => ("?", WARNING),
        };
        terminal.line(format_args!(
            "{style}{symbol} {}{style:#} {MUTED}{}{MUTED:#}",
            case.operation,
            case.classification.label()
        ))?;
        if case.classification != ops::VerificationClassification::Equivalent {
            terminal.line(format_args!("  {MUTED}{}{MUTED:#}", case.message))?;
        }
    }
    if let Some(path) = report_path {
        terminal.line(format_args!("{MUTED}report {}{MUTED:#}", path.display()))?;
    }
    Ok(())
}
