//! `stomp report grant <ID>`: one grant's storage and compute together,
//! suitable for a progress report or data management plan (§18).

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use jiff::Timestamp;
use serde::Serialize;

use super::totals_by_grant;
use crate::cmd::{Format, day_start, jobs::synced_catalog, local_date, local_time};
use crate::compute::Attributor;
use crate::config::Config;
use crate::paths;
use crate::scan::hist::{AGE_LABELS, Agg, Count, SIZE_LABELS, age_profile};
use crate::shares::{Shares, percent};
use crate::table::{Align, Document, Table};
use crate::units::{format_bytes, format_count, format_hours};

const YEAR: i64 = 365 * 86_400;
const TOP: usize = 10;

#[derive(Serialize)]
struct Report {
    id: String,
    title: Option<String>,
    pi: Option<String>,
    start: Option<String>,
    end: Option<String>,
    /// The period storage history and compute cover: `--from`/`--to`, by
    /// default the grant's start (or a year ago) to today.
    period_from: String,
    period_to: String,
    storage: Option<Storage>,
    storage_by_month: Vec<MonthStorage>,
    /// Storage held over the period, in decimal TB for an average month.
    #[serde(serialize_with = "crate::units::round2_opt")]
    tb_months: Option<f64>,
    /// Measurements more than two days apart make `tb_months` an estimate.
    tb_months_estimated: bool,
    #[serde(serialize_with = "crate::units::round2_opt")]
    storage_cost: Option<f64>,
    scan: Option<ScanSection>,
    /// Archives finished after the scan above, which its numbers don't reflect.
    archived_since_scan: usize,
    archives: Vec<crate::catalog::CatalogArchive>,
    compute_by_month: Vec<MonthCompute>,
    compute_total: MonthCompute,
    #[serde(serialize_with = "crate::units::round2_opt")]
    compute_cost: Option<f64>,
}

#[derive(Serialize)]
struct Storage {
    measured_at: Timestamp,
    bytes: u64,
    files: u64,
    dirs: Vec<DirValue>,
}

#[derive(Serialize)]
struct DirValue {
    path: String,
    /// The grant's share of the directory: 1 unless it's shared (§7.3).
    share: f64,
    /// The grant's part of the directory.
    bytes: u64,
    files: u64,
    /// The whole directory.
    dir_bytes: u64,
}

#[derive(Serialize)]
struct MonthStorage {
    month: String,
    bytes: u64,
}

#[derive(Serialize)]
struct ScanSection {
    scanned_at: Timestamp,
    ages: Vec<Bucket>,
    sizes: Vec<Bucket>,
    excluded: Vec<ExcludedDir>,
    file_types_from: Option<Timestamp>,
    file_types: Vec<FileType>,
    largest_files: Vec<LargeFile>,
}

#[derive(Serialize)]
struct Bucket {
    label: &'static str,
    files: u64,
    bytes: u64,
}

#[derive(Serialize)]
struct ExcludedDir {
    path: String,
    kind: &'static str,
    bytes: u64,
}

#[derive(Serialize)]
struct FileType {
    extension: String,
    files: u64,
    bytes: u64,
}

#[derive(Serialize)]
struct LargeFile {
    path: String,
    bytes: u64,
    modified: String,
}

#[derive(Serialize, Default)]
struct MonthCompute {
    month: String,
    jobs: u64,
    #[serde(serialize_with = "crate::units::round2")]
    cpu_hours: f64,
    #[serde(serialize_with = "crate::units::round2")]
    gpu_hours: f64,
}

pub fn grant(
    cfg: &Config,
    data_dir: &Path,
    id: &str,
    from: Option<&str>,
    to: Option<&str>,
    format: Format,
) -> Result<()> {
    if format == Format::Csv {
        bail!("the grant report has several sections; use --format table, md or json");
    }
    let grant = cfg
        .grant(id)
        .with_context(|| format!("no grant {id:?} in {}", paths::display(&cfg.source)))?;
    let (catalog, _) = synced_catalog(cfg, data_dir, true)?;
    let now = Timestamp::now().as_second();
    // The period: the whole grant so far by default, so final numbers are complete.
    let start = match from {
        Some(d) => day_start(d, false)?,
        None => match grant.start {
            Some(d) => day_start(&d.to_string(), false)?,
            None => now - YEAR,
        },
    };
    let end = to.map(|d| day_start(d, true)).transpose()?;
    if end.is_some_and(|e| e <= start) {
        bail!("--to is before the period's start");
    }
    let period_from = local_date(start);
    let period_to = match to {
        Some(d) => d.to_string(),
        None => local_date(now),
    };

    // Storage now, from the newest measurement.
    let storage = match catalog.measurement_at_or_before(now)? {
        Some((measurement, taken_at)) => {
            let samples = catalog.measurement_samples(measurement)?;
            let dirs: Vec<DirValue> = grant
                .dirs
                .iter()
                .filter_map(|d| {
                    let path = d.path.to_string_lossy();
                    let s = samples
                        .iter()
                        .find(|s| s.kind == "grant_dir" && s.path == path)?;
                    // Divided as `report history` divides it, so the numbers agree.
                    let shares = cfg.shares_for(&d.path);
                    let i = shares.ids().position(|g| g == id)?;
                    Some(DirValue {
                        path: paths::display(&d.path),
                        share: d.share,
                        bytes: shares.divide(s.bytes).0[i],
                        files: shares.divide(s.files).0[i],
                        dir_bytes: s.bytes,
                    })
                })
                .collect();
            Some(Storage {
                measured_at: Timestamp::from_second(taken_at)?,
                bytes: dirs.iter().map(|d| d.bytes).sum(),
                files: dirs.iter().map(|d| d.files).sum(),
                dirs,
            })
        }
        None => None,
    };

    // The last measurement of each month in the period.
    let mut by_measurement: BTreeMap<(i64, i64), Vec<_>> = BTreeMap::new();
    for s in catalog.samples(Some(start), end)? {
        by_measurement
            .entry((s.taken_at, s.measurement_id))
            .or_default()
            .push(s);
    }
    let mut monthly: BTreeMap<String, u64> = BTreeMap::new();
    for ((taken_at, _), samples) in by_measurement {
        let month = local_date(taken_at)
            .get(..7)
            .unwrap_or_default()
            .to_string();
        let bytes = totals_by_grant(cfg, &samples).get(id).map_or(0, |v| v.0);
        monthly.insert(month, bytes); // later measurements overwrite earlier ones
    }

    // Age and size profiles from the newest scan; grant rows are kept even in pruned scans.
    let scan = match catalog.latest_scan(false)? {
        Some(info) => {
            let mut agg = Agg::default();
            let mut excluded = Vec::new();
            for d in &grant.dirs {
                if let Some(row) = catalog.dir_row(info.id, &d.path)? {
                    agg.merge(&row.agg.scaled(d.share));
                }
                if info.detail != "pruned" {
                    for row in catalog.dir_rows(info.id, Some(&d.path))? {
                        if let Some(kind) = row.excluded {
                            excluded.push(ExcludedDir {
                                path: paths::display(&row.path),
                                kind: kind.as_str(),
                                bytes: row.agg.bytes,
                            });
                        }
                    }
                }
            }
            excluded.sort_by_key(|e| std::cmp::Reverse(e.bytes));
            let bucket = |labels: &[&'static str; 5], counts: [Count; 5]| -> Vec<Bucket> {
                labels
                    .iter()
                    .zip(counts)
                    .map(|(label, c)| Bucket {
                        label,
                        files: c.files,
                        bytes: c.bytes,
                    })
                    .collect()
            };
            let stats_scan = catalog.latest_file_stats_scan()?;
            let (file_types, largest_files) = match &stats_scan {
                Some(s) => (
                    catalog
                        .scan_extensions(s.id, "grant", id)?
                        .into_iter()
                        .take(TOP)
                        .map(|(extension, c)| FileType {
                            extension,
                            files: c.files,
                            bytes: c.bytes,
                        })
                        .collect(),
                    catalog
                        .scan_largest(s.id, "grant", id)?
                        .into_iter()
                        // Small files would only pad the list.
                        .filter(|(_, bytes, _)| *bytes >= 1 << 20)
                        .take(TOP)
                        .map(|(path, bytes, mtime)| LargeFile {
                            path: paths::display(&path),
                            bytes,
                            modified: mtime.map(local_date).unwrap_or_default(),
                        })
                        .collect(),
                ),
                None => (Vec::new(), Vec::new()),
            };
            Some(ScanSection {
                scanned_at: Timestamp::from_second(info.started_at)?,
                ages: bucket(&AGE_LABELS, age_profile(&agg.months, now)),
                sizes: bucket(&SIZE_LABELS, agg.sizes),
                excluded,
                file_types_from: stats_scan
                    .map(|s| Timestamp::from_second(s.started_at))
                    .transpose()?,
                file_types,
                largest_files,
            })
        }
        None => None,
    };

    let tb = super::history::grant_tb_months(cfg, &catalog, id, Some(start), end)?;
    let archived_since_scan = match &scan {
        Some(s) => catalog
            .archives()?
            .iter()
            .filter(|a| belongs(a, id))
            .filter_map(|a| a.finished_at.as_deref()?.parse::<Timestamp>().ok())
            .filter(|t| *t > s.scanned_at)
            .count(),
        None => 0,
    };

    // Compute per month in the period.
    let attributor = Attributor::new(cfg, catalog.tags()?);
    let mut compute: BTreeMap<String, MonthCompute> = BTreeMap::new();
    let mut compute_total = MonthCompute {
        month: "TOTAL".into(),
        ..MonthCompute::default()
    };
    for job in catalog.jobs_in_range(Some(start), end)? {
        // A job run in a shared directory counts with the grant's share of its hours.
        let share = attributor.attribute(&job).0.share_of(id);
        if share == 0.0 {
            continue;
        }
        let when = job.end_time.or(job.start_time).unwrap_or(now);
        let month = local_date(when).get(..7).unwrap_or_default().to_string();
        let entry = compute
            .entry(month.clone())
            .or_insert_with(|| MonthCompute {
                month,
                ..MonthCompute::default()
            });
        entry.jobs += 1;
        entry.cpu_hours += job.cpu_hours() * share;
        entry.gpu_hours += job.gpu_hours() * share;
        compute_total.jobs += 1;
        compute_total.cpu_hours += job.cpu_hours() * share;
        compute_total.gpu_hours += job.gpu_hours() * share;
    }
    let rates = &cfg.rates;
    let compute_cost = (rates.per_cpu_hour.is_some() || rates.per_gpu_hour.is_some()).then(|| {
        compute_total.cpu_hours * rates.per_cpu_hour.unwrap_or(0.0)
            + compute_total.gpu_hours * rates.per_gpu_hour.unwrap_or(0.0)
    });

    let report = Report {
        id: grant.id.clone(),
        title: grant.title.clone(),
        pi: grant.pi.clone(),
        start: grant.start.map(|d| d.to_string()),
        end: grant.end.map(|d| d.to_string()),
        period_from,
        period_to,
        storage,
        storage_by_month: monthly
            .into_iter()
            .map(|(month, bytes)| MonthStorage { month, bytes })
            .collect(),
        tb_months: tb.map(|t| t.0),
        tb_months_estimated: tb.is_some_and(|t| t.1 > 2 * 86_400),
        storage_cost: tb.and_then(|t| rates.per_tb_month.map(|r| t.0 * r)),
        scan,
        archived_since_scan,
        archives: catalog
            .archives()?
            .into_iter()
            .filter(|a| belongs(a, id))
            .collect(),
        compute_by_month: compute.into_values().collect(),
        compute_total,
        compute_cost,
    };
    match format {
        Format::Json => println!("{}", serde_json::to_string_pretty(&report)?),
        _ => print!("{}", render(&report).render(format == Format::Md)),
    }
    Ok(())
}

/// Whether an archive is of one of the grant's directories, alone or shared.
fn belongs(a: &crate::catalog::CatalogArchive, id: &str) -> bool {
    a.grant
        .as_deref()
        .is_some_and(|g| Shares::from_label(g).contains(id))
}

fn share(part: u64, whole: u64) -> String {
    if whole == 0 {
        "—".to_string()
    } else {
        format!("{:.0}%", part as f64 * 100.0 / whole as f64)
    }
}

fn render(r: &Report) -> Document {
    let mut doc = Document::default();
    doc.title(match &r.title {
        Some(t) => format!("Grant {}: {t}", r.id),
        None => format!("Grant {}", r.id),
    });
    let mut facts = Vec::new();
    if let Some(pi) = &r.pi {
        facts.push(format!("PI: {pi}"));
    }
    match (&r.start, &r.end) {
        (Some(s), Some(e)) => facts.push(format!("{s} to {e}")),
        (None, Some(e)) => facts.push(format!("ends {e}")),
        (Some(s), None) => facts.push(format!("from {s}")),
        (None, None) => {}
    }
    if !facts.is_empty() {
        doc.text(facts.join(" · "));
    }
    doc.text(format!(
        "Storage history and compute cover {} to {}.",
        r.period_from, r.period_to
    ));

    doc.heading("Storage");
    match &r.storage {
        Some(s) => {
            doc.text(format!("Measured {}.", local_time(s.measured_at)));
            let shared = s.dirs.iter().any(|d| d.share < 1.0);
            let mut columns = vec![
                ("DIRECTORY", Align::Left),
                ("SIZE", Align::Right),
                ("FILES", Align::Right),
            ];
            if shared {
                columns.push(("SHARE", Align::Left));
            }
            let mut t = Table::new(&columns);
            for d in &s.dirs {
                let mut cells = vec![d.path.clone(), format_bytes(d.bytes), format_count(d.files)];
                if shared {
                    cells.push(if d.share < 1.0 {
                        format!("{} of {}", percent(d.share), format_bytes(d.dir_bytes))
                    } else {
                        String::new()
                    });
                }
                t.row(cells);
            }
            if s.dirs.len() > 1 {
                t.rule();
                let mut cells = vec!["TOTAL".into(), format_bytes(s.bytes), format_count(s.files)];
                if shared {
                    cells.push(String::new());
                }
                t.row(cells);
            }
            doc.table(t);
            if shared {
                doc.text(
                    "This grant shares some of its directories, and counts its share of them: in storage, \
                     file counts, data age, file sizes and types, and the hours of jobs run in them. \
                     Lists of directories and files show their full sizes.",
                );
            }
        }
        None => doc.text("No measurements yet; run `stomp usage`."),
    }
    if r.storage_by_month.len() > 1 {
        doc.heading("Storage by month");
        let mut t = Table::new(&[("MONTH", Align::Left), ("SIZE", Align::Right)]);
        for m in &r.storage_by_month {
            t.row(vec![m.month.clone(), format_bytes(m.bytes)]);
        }
        doc.table(t);
    }
    if let Some(tb) = r.tb_months {
        doc.text(format!(
            "Storage over the period: {tb:.2} TB-months{}{}.",
            match r.storage_cost {
                Some(cost) => format!(", about {cost:.2} at the configured rate"),
                None => String::new(),
            },
            if r.tb_months_estimated {
                " (estimated: measurements are more than two days apart in places)"
            } else {
                ""
            }
        ));
    }

    match &r.scan {
        Some(scan) => {
            let total: u64 = scan.ages.iter().map(|b| b.bytes).sum();
            doc.heading("Data age");
            doc.text(format!(
                "By last modification, from the scan of {}. Software environments and caches aren't included.",
                local_time(scan.scanned_at)
            ));
            if r.archived_since_scan > 0 {
                doc.text(format!(
                    "{} archive(s) finished since this scan, so the sections from it still include \
                     their data; run `stomp scan` for current numbers.",
                    r.archived_since_scan
                ));
            }
            let mut t = Table::new(&[
                ("LAST MODIFIED", Align::Left),
                ("SIZE", Align::Right),
                ("FILES", Align::Right),
                ("SHARE", Align::Right),
            ]);
            for b in &scan.ages {
                t.row(vec![
                    b.label.to_string(),
                    format_bytes(b.bytes),
                    format_count(b.files),
                    share(b.bytes, total),
                ]);
            }
            doc.table(t);

            doc.heading("File sizes");
            let mut t = Table::new(&[
                ("FILE SIZE", Align::Left),
                ("FILES", Align::Right),
                ("TOTAL SIZE", Align::Right),
            ]);
            for b in &scan.sizes {
                t.row(vec![
                    b.label.to_string(),
                    format_count(b.files),
                    format_bytes(b.bytes),
                ]);
            }
            doc.table(t);

            if !scan.excluded.is_empty() {
                doc.heading("Environments and caches");
                doc.text("Counted in the grant's storage but not scanned or archived.");
                let mut t = Table::new(&[
                    ("KIND", Align::Left),
                    ("SIZE", Align::Right),
                    ("PATH", Align::Left),
                ]);
                for e in &scan.excluded {
                    t.row(vec![
                        e.kind.to_string(),
                        format_bytes(e.bytes),
                        e.path.clone(),
                    ]);
                }
                doc.table(t);
            }
            if !scan.file_types.is_empty() {
                doc.heading("File types");
                if let Some(from) = scan.file_types_from {
                    doc.text(format!(
                        "Top {TOP}, from the full scan of {}.",
                        local_time(from)
                    ));
                }
                let mut t = Table::new(&[
                    ("EXTENSION", Align::Left),
                    ("FILES", Align::Right),
                    ("SIZE", Align::Right),
                ]);
                for f in &scan.file_types {
                    t.row(vec![
                        f.extension.clone(),
                        format_count(f.files),
                        format_bytes(f.bytes),
                    ]);
                }
                doc.table(t);
            }
            if !scan.largest_files.is_empty() {
                doc.heading("Largest files");
                let mut t = Table::new(&[
                    ("SIZE", Align::Right),
                    ("MODIFIED", Align::Left),
                    ("PATH", Align::Left),
                ]);
                for f in &scan.largest_files {
                    t.row(vec![
                        format_bytes(f.bytes),
                        f.modified.clone(),
                        f.path.clone(),
                    ]);
                }
                doc.table(t);
            }
        }
        None => {
            doc.heading("Data age");
            doc.text(
                "No scan yet; run `stomp scan` for age profiles, file types and largest files.",
            );
        }
    }

    if !r.archives.is_empty() {
        doc.heading("Archives");
        let mut t = Table::new(&[
            ("ARCHIVE", Align::Left),
            ("WHERE", Align::Left),
            ("STATE", Align::Left),
            ("ORIGINAL", Align::Right),
            ("STORED", Align::Right),
            ("DIRECTORY", Align::Left),
        ]);
        for a in &r.archives {
            t.row(vec![
                a.id.clone(),
                a.destination.clone(),
                a.state.clone(),
                format_bytes(a.bytes),
                if a.compressed > 0 {
                    format_bytes(a.compressed)
                } else {
                    "—".into()
                },
                paths::display(Path::new(&a.source)),
            ]);
        }
        doc.table(t);
    }

    doc.heading("Compute by month");
    if r.compute_by_month.is_empty() {
        doc.text("No jobs attributed to this grant in this period.");
    } else {
        let mut t = Table::new(&[
            ("MONTH", Align::Left),
            ("JOBS", Align::Right),
            ("CPU-HOURS", Align::Right),
            ("GPU-HOURS", Align::Right),
        ]);
        for m in r.compute_by_month.iter().chain(
            // A total row when there's more than one month to add up.
            (r.compute_by_month.len() > 1).then_some(&r.compute_total),
        ) {
            if m.month == "TOTAL" {
                t.rule();
            }
            t.row(vec![
                m.month.clone(),
                m.jobs.to_string(),
                format_hours(m.cpu_hours),
                format_hours(m.gpu_hours),
            ]);
        }
        doc.table(t);
        if let Some(cost) = r.compute_cost {
            doc.text(format!("About {cost:.2} at the configured rates."));
        }
    }
    doc
}
