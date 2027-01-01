//! Thin CLI for the unified economy evaluation harness.
//!
//! No default writes: reports/cache/predictions are written only to explicit
//! `--out` / `--cache-dir` / `--predictions-out` paths (normally gitignored
//! under `eval/`). `--self-test` runs synthetic/redacted fixtures without raw
//! demos; `--dry-run`/`--validate` are read-only discovery/validation modes.

use gegenschlag_engine::economy_eval::calibration::derive_calibration_from_report;
use gegenschlag_engine::economy_eval::corpus::{
    discover_corpus, load_ground_truth, DiscoveryOptions, CACHE_EXTRACTOR_VERSION,
};
use gegenschlag_engine::economy_eval::harness::{run_evaluation, EvalOptions, HARNESS_VERSION};
use gegenschlag_engine::economy_eval::model::{
    default_regimes, parse_regime, BUILTIN_REGIMES, OBSERVABLE_DERIVATION_VERSION,
};
use gegenschlag_engine::economy_eval::predictions::EvalPredictorKind;
use gegenschlag_engine::economy_eval::report::{
    render_summary, write_classes_csv, write_metrics_csv, write_report_json, write_summary,
    EvalReport, SelectionSummary, SelfTestSummary, VersionsSummary, REPORT_SCHEMA,
};
use gegenschlag_engine::economy_eval::review::DEFAULT_REVIEW_TOP;
use gegenschlag_engine::economy_eval::run_self_test;
use std::path::PathBuf;
use std::time::Instant;

const USAGE: &str = r#"Unified economy fixture/evaluation harness

Usage:
  unified-economy-eval --self-test [--out <dir>] [--json]
  unified-economy-eval --dry-run | --validate [selection/cache flags]
  unified-economy-eval --out <dir> [selection/cache/regime flags]
  unified-economy-eval --out <dir> --predictions <file.jsonl> [--baseline-predictions <file.jsonl>]

Selection:
  --demos-dir <dir>            Local demo directory (default: <repo>/demos)
  --ground-truth-dir <dir>     Ground-truth cache dir (default: auto-discover)
  --corpus-index <file>        Optional synthetic GSI corpus index.json
  --observables <file>         Optional legacy observables.jsonl (detected/reported)
  --demos <substr,...>         Substring filter on demo/slug/map
  --limit <n>                  Deterministic max demos (sorted by slug)
  --evidence-regimes <list>    Comma list or 'all' (default: roster_kda)
                               built-ins: public, roster, roster_kda, killfeed,
                               killfeed_kda, scoreboard_money_oracle,
                               local_gsi_oracle, killfeed_scoreboard_money_oracle
  --expert <id>                Registered expert id (baseline mode; default: generic-rules)
  --predictor <mode>           baseline | unified-mixture | unified-joint (default: baseline)
  --particles <n>              Particle count for particle experts (default: 64)
  --roster-size <n>            Assumed roster size for coherence (default: 5)
  --leave-out <dim>            demo | map | session | none (default: none)

Cache / extraction:
  --cache-dir <dir>            Explicit cache index dir (default: <out>/cache)
  --no-cache                   Disable cache read/write
  --refresh-cache              Ignore existing cache index entries
  --hash-demos                 Include SHA-256 of demo files in fingerprints
  --extract-missing            Build missing/stale GT via Node builder wrapper
  --dry-run                    Read-only discovery/plan; writes nothing
  --validate                   Read-only validation; nonzero on missing/invalid GT

Predictions / outputs:
  --predictions <file.jsonl>   Evaluate external unified prediction records
  --predictions-out <file>     Stream baseline predictions to explicit JSONL path
  --baseline-predictions <file> Compare against baseline prediction JSONL
  --review-out <dir>           Write local semantic review pack (rounds.jsonl,
                               review.md) with estimates side-by-side demo truth
  --review-top <n>             Max detailed discrepancies in review.md
                               (default: 25; 0 = all)
  --calibration-out <file>     Write aggregate-only derived calibration fixture JSON
  --out <dir>                  Explicit output dir (report.json, summary.txt,
                               metrics.csv, classes.csv)
  --json                       Print report JSON to stdout
  --quiet                      Suppress human summary on stdout
  --self-test                  Run synthetic/redacted pure self-tests
  --help                       Show this help
"#;

#[derive(Default)]
struct CliArgs {
    self_test: bool,
    dry_run: bool,
    validate: bool,
    json: bool,
    quiet: bool,
    help: bool,
    no_cache: bool,
    refresh_cache: bool,
    hash_demos: bool,
    extract_missing: bool,
    demos_dir: Option<PathBuf>,
    ground_truth_dir: Option<PathBuf>,
    corpus_index: Option<PathBuf>,
    observables: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
    out: Option<PathBuf>,
    demos: Vec<String>,
    limit: Option<usize>,
    regimes: Vec<String>,
    expert: Option<String>,
    predictor: Option<String>,
    particles: Option<usize>,
    roster_size: Option<u32>,
    leave_out: Option<String>,
    predictions: Option<PathBuf>,
    predictions_out: Option<PathBuf>,
    baseline_predictions: Option<PathBuf>,
    review_out: Option<PathBuf>,
    review_top: Option<usize>,
    calibration_out: Option<PathBuf>,
}

fn parse_usize(value: &str, flag: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|_| format!("invalid integer for {flag}: '{value}'"))
}

fn parse_args() -> Result<CliArgs, String> {
    let mut args = CliArgs::default();
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < raw.len() {
        let arg = raw[index].as_str();
        let mut next_value = || -> Result<String, String> {
            index += 1;
            raw.get(index)
                .cloned()
                .ok_or_else(|| format!("missing value for {arg}"))
        };
        match arg {
            "--help" | "-h" => args.help = true,
            "--self-test" => args.self_test = true,
            "--dry-run" => args.dry_run = true,
            "--validate" => args.validate = true,
            "--json" => args.json = true,
            "--quiet" => args.quiet = true,
            "--no-cache" => args.no_cache = true,
            "--refresh-cache" => args.refresh_cache = true,
            "--hash-demos" => args.hash_demos = true,
            "--extract-missing" => args.extract_missing = true,
            "--demos-dir" => args.demos_dir = Some(PathBuf::from(next_value()?)),
            "--ground-truth-dir" => args.ground_truth_dir = Some(PathBuf::from(next_value()?)),
            "--corpus-index" => args.corpus_index = Some(PathBuf::from(next_value()?)),
            "--observables" => args.observables = Some(PathBuf::from(next_value()?)),
            "--cache-dir" => args.cache_dir = Some(PathBuf::from(next_value()?)),
            "--out" => args.out = Some(PathBuf::from(next_value()?)),
            "--demos" => {
                args.demos = next_value()?
                    .split(',')
                    .map(|value| value.trim().to_string())
                    .filter(|value| !value.is_empty())
                    .collect();
            }
            "--limit" => args.limit = Some(parse_usize(&next_value()?, "--limit")?),
            "--evidence-regimes" => {
                let value = next_value()?;
                if value.trim().eq_ignore_ascii_case("all") {
                    args.regimes = BUILTIN_REGIMES
                        .iter()
                        .map(|name| (*name).to_string())
                        .collect();
                } else {
                    args.regimes = value
                        .split(',')
                        .map(|item| item.trim().to_string())
                        .filter(|item| !item.is_empty())
                        .collect();
                }
            }
            "--expert" => args.expert = Some(next_value()?),
            "--predictor" => args.predictor = Some(next_value()?),
            "--particles" => args.particles = Some(parse_usize(&next_value()?, "--particles")?),
            "--roster-size" => {
                let value = parse_usize(&next_value()?, "--roster-size")?;
                if value == 0 {
                    return Err("--roster-size must be >= 1".to_string());
                }
                args.roster_size = Some(value as u32);
            }
            "--leave-out" => args.leave_out = Some(next_value()?),
            "--predictions" => args.predictions = Some(PathBuf::from(next_value()?)),
            "--predictions-out" => args.predictions_out = Some(PathBuf::from(next_value()?)),
            "--baseline-predictions" => {
                args.baseline_predictions = Some(PathBuf::from(next_value()?))
            }
            "--review-out" => args.review_out = Some(PathBuf::from(next_value()?)),
            "--review-top" => args.review_top = Some(parse_usize(&next_value()?, "--review-top")?),
            "--calibration-out" => args.calibration_out = Some(PathBuf::from(next_value()?)),
            other => return Err(format!("unknown argument: {other}")),
        }
        index += 1;
    }
    Ok(args)
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn self_test_report(summary: SelfTestSummary) -> EvalReport {
    let mut report = EvalReport::default();
    report.schema = REPORT_SCHEMA.to_string();
    report.harness_version = HARNESS_VERSION.to_string();
    report.selection = SelectionSummary {
        predictor: "self-test".to_string(),
        demos: vec!["synthetic".to_string()],
        demo_count: 1,
        dry_run: true,
        ..Default::default()
    };
    report.versions = VersionsSummary {
        harness_version: HARNESS_VERSION.to_string(),
        unified_contract_version:
            gegenschlag_engine::core::economy_estimation::unified::UNIFIED_CONTRACT_VERSION
                .to_string(),
        unified_estimator_version:
            gegenschlag_engine::core::economy_estimation::unified::UNIFIED_ESTIMATOR_VERSION
                .to_string(),
        band_policy_version:
            gegenschlag_engine::core::economy_estimation::unified::UNIFIED_BAND_POLICY_VERSION
                .to_string(),
        ruleset_version: "cs2-2025.12".to_string(),
        price_table_version: "cs2-prices-2025.12".to_string(),
        cache_extractor_version: CACHE_EXTRACTOR_VERSION.to_string(),
        observable_derivation_version: OBSERVABLE_DERIVATION_VERSION.to_string(),
    };
    report.self_test = Some(summary);
    report
}

fn main() {
    let code = run_main();
    std::process::exit(code);
}

fn run_main() -> i32 {
    let args = match parse_args() {
        Ok(args) => args,
        Err(err) => {
            eprintln!("error: {err}\n\n{USAGE}");
            return 2;
        }
    };
    if args.help {
        print!("{USAGE}");
        return 0;
    }
    let root = repo_root();

    if args.self_test {
        let summary = run_self_test();
        let report = self_test_report(summary.clone());
        let text = render_summary(&report);
        if let Some(out_dir) = args.out.as_deref() {
            if !args.dry_run {
                if let Err(err) = write_report_json(&out_dir.join("report.json"), &report)
                    .and_then(|_| write_summary(&out_dir.join("summary.txt"), &text))
                {
                    eprintln!("error: {err}");
                    return 1;
                }
            }
        }
        if args.json {
            match serde_json::to_string_pretty(&report) {
                Ok(json) => println!("{json}"),
                Err(err) => {
                    eprintln!("error: serialize self-test report: {err}");
                    return 1;
                }
            }
        } else if !args.quiet {
            print!("{text}");
        }
        return if summary.passed { 0 } else { 1 };
    }

    let out_dir = args.out.clone();
    let read_only = args.dry_run || args.validate;
    if !read_only && out_dir.is_none() && args.review_out.is_none() {
        eprintln!(
            "error: explicit --out <dir> or --review-out <dir> is required (no default writes); use --dry-run/--validate or --self-test for read-only modes"
        );
        return 2;
    }
    if let Some(predictions) = args.predictions.as_deref() {
        if !predictions.is_file() {
            eprintln!(
                "error: predictions file not found: {}",
                predictions.display()
            );
            return 2;
        }
    }
    if let Some(baseline) = args.baseline_predictions.as_deref() {
        if !baseline.is_file() {
            eprintln!(
                "error: baseline predictions file not found: {}",
                baseline.display()
            );
            return 2;
        }
    }
    if let Some(observables) = args.observables.as_deref() {
        if !observables.is_file() {
            eprintln!(
                "error: legacy observables file not found: {}",
                observables.display()
            );
            return 2;
        }
    }
    let regimes = if args.regimes.is_empty() {
        match default_regimes() {
            Ok(regimes) => regimes,
            Err(err) => {
                eprintln!("error: {err}");
                return 2;
            }
        }
    } else {
        let mut regimes = Vec::new();
        for name in &args.regimes {
            match parse_regime(name) {
                Ok(regime) => regimes.push(regime),
                Err(err) => {
                    eprintln!("error: {err}");
                    return 2;
                }
            }
        }
        regimes
    };
    let leave_out = match args.leave_out.as_deref() {
        None | Some("") | Some("none") => None,
        Some(dim @ ("demo" | "map" | "session")) => Some(dim.to_string()),
        Some(other) => {
            eprintln!("error: invalid --leave-out '{other}' (expected demo, map, session or none)");
            return 2;
        }
    };
    let cache_dir = if args.no_cache {
        None
    } else if let Some(explicit) = args.cache_dir.clone() {
        Some(explicit)
    } else {
        out_dir.as_ref().map(|dir| dir.join("cache"))
    };
    let discovery = DiscoveryOptions {
        repo_root: root.clone(),
        demos_dir: args.demos_dir.clone(),
        ground_truth_dir: args.ground_truth_dir.clone(),
        corpus_index: args.corpus_index.clone(),
        cache_dir: cache_dir.clone(),
        observables: args.observables.clone(),
        demo_filters: args.demos.clone(),
        limit: args.limit,
        hash_demos: args.hash_demos,
        refresh_cache: args.refresh_cache,
        extract_missing: args.extract_missing,
        no_cache: args.no_cache,
        read_only,
    };

    if args.dry_run || args.validate {
        let result = match discover_corpus(&discovery) {
            Ok(result) => result,
            Err(err) => {
                eprintln!("error: {err}");
                return 1;
            }
        };
        println!(
            "{}: would evaluate {} demo{} (cache hits {}, misses {}, skipped missing GT {}, extraction needed {})",
            if args.validate { "validate" } else { "dry-run" },
            result.candidates.len(),
            if result.candidates.len() == 1 { "" } else { "s" },
            result.stats.cache_hits,
            result.stats.cache_misses,
            result.stats.skipped_missing_ground_truth,
            result.extraction_needed.len(),
        );
        if let Some(out) = out_dir.as_ref() {
            println!("planned output dir: {}", out.display());
        }
        for warning in &result.warnings {
            eprintln!("warning: {warning}");
        }
        for error in &result.errors {
            eprintln!("error: {error}");
        }
        if args.validate {
            let mut failed = false;
            if result.candidates.is_empty() {
                eprintln!("error: no demos with valid ground truth were selected");
                failed = true;
            }
            if result.stats.skipped_missing_ground_truth > 0 {
                if args.demos.is_empty() {
                    eprintln!(
                        "warning: {} demo file(s) without cached ground truth were skipped (use --extract-missing to build them)",
                        result.stats.skipped_missing_ground_truth
                    );
                } else {
                    eprintln!(
                        "error: {} explicitly requested/filtered demo(s) have missing/stale ground truth",
                        result.stats.skipped_missing_ground_truth
                    );
                    failed = true;
                }
            }
            let mut total_rounds = 0usize;
            for candidate in &result.candidates {
                match load_ground_truth(&candidate.ground_truth_path) {
                    Ok(doc) => {
                        if doc.rounds.is_empty() {
                            eprintln!(
                                "error: ground truth {} has no rounds",
                                candidate.ground_truth_path.display()
                            );
                            failed = true;
                        } else {
                            total_rounds += doc.rounds.len();
                        }
                    }
                    Err(err) => {
                        eprintln!("error: invalid ground truth for {}: {err}", candidate.slug);
                        failed = true;
                    }
                }
            }
            if !result.errors.is_empty() {
                failed = true;
            }
            if failed {
                return 1;
            }
            println!(
                "validation OK: {} demo(s), {} round(s) parsed from {} ground-truth fixture(s) found",
                result.candidates.len(),
                total_rounds,
                result.stats.ground_truth_fixtures_found
            );
        }
        return 0;
    }

    let predictor_kind = match args.predictor.as_deref() {
        Some(value) => match EvalPredictorKind::parse(value) {
            Ok(kind) => kind,
            Err(err) => {
                eprintln!("error: {err}");
                return 2;
            }
        },
        None => EvalPredictorKind::ExpertBaseline,
    };
    let options = EvalOptions {
        repo_root: root,
        discovery,
        regimes,
        expert: args
            .expert
            .clone()
            .unwrap_or_else(|| "generic-rules".to_string()),
        predictor_kind,
        particles: args.particles.unwrap_or(64),
        predictions_input: args.predictions.clone(),
        predictions_out: args.predictions_out.clone(),
        baseline_predictions: args.baseline_predictions.clone(),
        leave_out,
        default_roster_size: args.roster_size.unwrap_or(5),
        review_out: args.review_out.clone(),
        review_top: args.review_top.unwrap_or(DEFAULT_REVIEW_TOP),
    };
    let started = Instant::now();
    let output = match run_evaluation(&options) {
        Ok(output) => output,
        Err(err) => {
            eprintln!("error: {err}");
            return 1;
        }
    };
    let elapsed = started.elapsed();
    if let Some(out_dir) = out_dir.as_deref() {
        let mut write_result = write_report_json(&out_dir.join("report.json"), &output.report)
            .and_then(|_| write_summary(&out_dir.join("summary.txt"), &output.summary))
            .and_then(|_| write_metrics_csv(&out_dir.join("metrics.csv"), &output.report))
            .and_then(|_| write_classes_csv(&out_dir.join("classes.csv"), &output.report));
        if write_result.is_ok() {
            write_result = Ok(());
        }
        if let Err(err) = write_result {
            eprintln!("error: {err}");
            return 1;
        }
        if output.predictions_written {
            if let Some(path) = args.predictions_out.as_ref() {
                eprintln!("wrote predictions JSONL: {}", path.display());
            }
        }
    }
    if output.review_written {
        if let Some(dir) = args.review_out.as_ref() {
            eprintln!("wrote semantic review pack: {}", dir.display());
        }
    }
    if let Some(path) = args.calibration_out.as_deref() {
        if read_only {
            eprintln!(
                "calibration-out {} not written in read-only/dry-run/validate mode",
                path.display()
            );
        } else {
            let calibration = derive_calibration_from_report(&output.report);
            let write = || -> Result<(), String> {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|err| format!("create {}: {err}", parent.display()))?;
                }
                let text = serde_json::to_string_pretty(&calibration)
                    .map_err(|err| format!("serialize calibration: {err}"))?;
                std::fs::write(path, format!("{text}\n"))
                    .map_err(|err| format!("write {}: {err}", path.display()))
            };
            if let Err(err) = write() {
                eprintln!("error: {err}");
                return 1;
            }
            eprintln!("wrote aggregate calibration fixture: {}", path.display());
        }
    }
    if args.json {
        match serde_json::to_string_pretty(&output.report) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("error: serialize report: {err}");
                return 1;
            }
        }
    } else if !args.quiet {
        print!("{}", output.summary);
    }
    eprintln!(
        "eval: {} record(s) in {:.2}s (cache hits {}, misses {}, extractions {}; cache index written: {})",
        output.records_evaluated,
        elapsed.as_secs_f64(),
        output.report.cache.cache_hits,
        output.report.cache.cache_misses,
        output.report.cache.extractions_invoked,
        output.report.cache.cache_index_written,
    );
    for warning in &output.warnings {
        eprintln!("warning: {warning}");
    }
    for error in &output.errors {
        eprintln!("error: {error}");
    }
    if output.records_evaluated == 0 {
        eprintln!("error: no prediction records were evaluated");
        return 1;
    }
    if !output.errors.is_empty() {
        return 1;
    }
    0
}
