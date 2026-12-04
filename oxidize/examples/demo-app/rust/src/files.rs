//! Big-file work in Rust: CSV reports and XLSX exports. Large data never
//! crosses PHP <-> Rust as arrays: Rust gets a file path (an upload's temp
//! file) or the raw body bytes, and returns a small result or the file bytes.

use oxidize::prelude::*;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize, Default)]
pub struct Group {
    pub rows: u64,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
}

#[derive(Serialize)]
pub struct CsvReport {
    pub rows: u64,
    pub groups: BTreeMap<String, Group>,
    pub engine: &'static str,
}

fn report<R: std::io::Read>(input: R, group_by: &str, sum: &str) -> Result<CsvReport, String> {
    let mut reader = csv::Reader::from_reader(input);
    let headers = reader.byte_headers().map_err(|e| e.to_string())?.clone();
    let col = |name: &str| {
        headers
            .iter()
            .position(|h| h == name.as_bytes())
            .ok_or_else(|| format!("no column \"{name}\""))
    };
    let (g, s) = (col(group_by)?, col(sum)?);
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let mut rows = 0;
    let mut rec = csv::ByteRecord::new();
    while reader
        .read_byte_record(&mut rec)
        .map_err(|e| e.to_string())?
    {
        let key = String::from_utf8_lossy(&rec[g]).into_owned();
        let v: f64 = std::str::from_utf8(&rec[s])
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .unwrap_or(0.0);
        let e = groups.entry(key).or_insert_with(|| Group {
            min: f64::MAX,
            max: f64::MIN,
            ..Group::default()
        });
        e.rows += 1;
        e.sum += v;
        e.min = e.min.min(v);
        e.max = e.max.max(v);
        rows += 1;
    }
    for e in groups.values_mut() {
        e.sum = (e.sum * 100.0).round() / 100.0;
    }
    Ok(CsvReport {
        rows,
        groups,
        engine: "rust",
    })
}

/// From PHP: `$rust->csvReport($upload->getPathname(), 'region', 'amount')`.
#[rust_fn]
#[fallible]
fn csv_report(path: String, group_by: String, sum: String) -> Result<CsvReport, String> {
    let file = std::fs::File::open(&path).map_err(|e| format!("{path}: {e}"))?;
    report(
        std::io::BufReader::with_capacity(1 << 16, file),
        &group_by,
        &sum,
    )
}

/// API variant: the CSV is the raw request body (text/csv).
#[route("/rust/csv/report", methods = ["POST"], name = "rust_csv_report", fast)]
fn csv_report_body(req: Request) -> Result<Json<CsvReport>, HttpError> {
    let group_by = req.query("group_by").unwrap_or("region").to_string();
    let sum = req.query("sum").unwrap_or("amount").to_string();
    report(req.body.as_bytes(), &group_by, &sum)
        .map(Json)
        .map_err(|e| HttpError::new(400, e))
}

/// An XLSX export of `rows` rows, built in memory.
#[route("/rust/export.xlsx", methods = ["GET"], name = "rust_export_xlsx", fast)]
fn export_xlsx(req: Request) -> Result<Response, HttpError> {
    let rows: u32 = req
        .query("rows")
        .and_then(|r| r.parse().ok())
        .unwrap_or(10_000)
        .min(1_048_575);
    let mut wb = rust_xlsxwriter::Workbook::new();
    let ws = wb.add_worksheet();
    let err = |e: rust_xlsxwriter::XlsxError| HttpError::new(500, e.to_string());
    for (c, h) in ["id", "region", "amount", "date", "customer"]
        .iter()
        .enumerate()
    {
        ws.write_string(0, c as u16, *h).map_err(err)?;
    }
    let regions = ["north", "south", "east", "west", "central"];
    for i in 1..=rows {
        ws.write_number(i, 0, f64::from(i)).map_err(err)?;
        ws.write_string(i, 1, regions[(i % 5) as usize])
            .map_err(err)?;
        ws.write_number(i, 2, f64::from(i % 100_000) / 100.0)
            .map_err(err)?;
        ws.write_string(i, 3, format!("2026-{:02}-{:02}", i % 12 + 1, i % 28 + 1))
            .map_err(err)?;
        ws.write_string(i, 4, format!("Customer {}", i % 9973))
            .map_err(err)?;
    }
    let bytes = wb.save_to_buffer().map_err(err)?;
    Ok(Response::new(200, bytes)
        .with_header(
            "content-type",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        )
        .with_header(
            "content-disposition",
            "attachment; filename=\"export.xlsx\"",
        ))
}
