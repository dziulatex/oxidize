//! Text output of the `debug:*` commands, laid out like Symfony's console tables.

use serde_json::Value;

/// A Symfony-style table: dashed rules around the header and the body.
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            let longest = cell.lines().map(|l| l.chars().count()).max().unwrap_or(0);
            *w = (*w).max(longest);
        }
    }
    let rule = format!(
        " {}",
        widths
            .iter()
            .map(|w| "-".repeat(w + 2))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let line = |cells: Vec<&str>| {
        let parts: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(c, w)| format!(" {c:<w$} "))
            .collect();
        format!(" {}", parts.join(" ")).trim_end().to_owned()
    };
    let mut out = vec![rule.clone(), line(headers.to_vec()), rule.clone()];
    for row in rows {
        let height = row
            .iter()
            .map(|c| c.lines().count().max(1))
            .max()
            .unwrap_or(1);
        for i in 0..height {
            out.push(line(
                row.iter().map(|c| c.lines().nth(i).unwrap_or("")).collect(),
            ));
        }
    }
    out.push(rule);
    out.join("\n")
}

fn services_of(m: &Value) -> &[Value] {
    m["services"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

fn s(v: &Value) -> String {
    match v {
        Value::String(x) => x.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn title(m: &Value, what: &str) -> String {
    format!(
        "Weld {what} (crate \"{}\", environment \"{}\")\n",
        s(&m["crate"]),
        s(&m["environment"])
    )
}

/// `debug:container`
pub fn services(m: &Value, show_private: bool) -> String {
    let rows: Vec<Vec<String>> = services_of(m)
        .iter()
        .filter(|svc| show_private || svc["public"] == true)
        .map(|svc| {
            let flags = [
                if svc["public"] == true {
                    "public"
                } else {
                    "private"
                },
                if svc["shared"] == true {
                    "shared"
                } else {
                    "not shared"
                },
            ];
            vec![
                s(&svc["id"]),
                s(&svc["getter"]).to_owned() + "()",
                flags.join(", "),
            ]
        })
        .collect();
    let mut out = title(m, "Container Services");
    out.push_str(&table(&["Service ID", "Getter", "Visibility"], &rows));
    let aliases = m["aliases"].as_object().map(|a| a.len()).unwrap_or(0);
    out.push_str(&format!(
        "\n\n {} service(s) shown, {aliases} alias(es). Use --show-private for private services, an ID for details.",
        rows.len()
    ));
    out
}

/// `debug:container ID`: an exact id, or the only id containing the text.
pub fn service(m: &Value, query: &str) -> Result<String, String> {
    let all = services_of(m);
    let matches: Vec<&Value> = match all.iter().find(|svc| svc["id"] == query) {
        Some(exact) => vec![exact],
        None => {
            let q = query.to_lowercase();
            all.iter()
                .filter(|svc| s(&svc["id"]).to_lowercase().contains(&q))
                .collect()
        }
    };
    let svc = match matches.as_slice() {
        [one] => *one,
        [] => return Err(format!("No services found that match \"{query}\".")),
        many => {
            let ids: Vec<String> = many
                .iter()
                .map(|svc| format!("  {}", s(&svc["id"])))
                .collect();
            return Err(format!(
                "Several services match \"{query}\":\n{}",
                ids.join("\n")
            ));
        }
    };
    let list = |v: &Value, f: &dyn Fn(&Value) -> String| -> String {
        let items: Vec<String> = v
            .as_array()
            .map(|a| a.iter().map(f).collect())
            .unwrap_or_default();
        if items.is_empty() {
            "-".into()
        } else {
            items.join("\n")
        }
    };
    let arg = |a: &Value| format!("{}: {} = {}", s(&a["name"]), s(&a["type"]), s(&a["value"]));
    let tag = |t: &Value| {
        let attrs = t["attributes"].as_object().map(|o| {
            o.iter()
                .map(|(k, v)| format!(", {k}: {}", s(v)))
                .collect::<String>()
        });
        format!(
            "{} (priority: {}{})",
            s(&t["name"]),
            s(&t["priority"]),
            attrs.unwrap_or_default()
        )
    };
    let call = |c: &Value| {
        format!(
            "{}({})",
            s(&c["method"]),
            list(&c["arguments"], &arg).replace('\n', ", ")
        )
    };
    let yes = |v: &Value| {
        if *v == true {
            "yes".to_owned()
        } else {
            "no".to_owned()
        }
    };
    let decorates = match &svc["decorates"] {
        Value::Null => "-".into(),
        d => format!(
            "{} (priority {}, on_invalid {})",
            s(&d["target"]),
            s(&d["priority"]),
            s(&d["on_invalid"])
        ),
    };
    let rows = vec![
        vec!["Service ID".into(), s(&svc["id"])],
        vec!["Class".into(), s(&svc["class"])],
        vec!["Getter".into(), format!("{}()", s(&svc["getter"]))],
        vec!["Tags".into(), list(&svc["tags"], &tag)],
        vec!["Public".into(), yes(&svc["public"])],
        vec!["Shared".into(), yes(&svc["shared"])],
        vec!["Synthetic".into(), yes(&svc["synthetic"])],
        vec!["Constructor".into(), s(&svc["constructor"])],
        vec!["Arguments".into(), list(&svc["arguments"], &arg)],
        vec!["Calls".into(), list(&svc["calls"], &call)],
        vec![
            "Configurator".into(),
            if svc["configurator"].is_null() {
                "-".into()
            } else {
                s(&svc["configurator"])
            },
        ],
        vec!["Decorates".into(), decorates],
    ];
    Ok(format!(
        "Information for Service \"{}\"\n{}",
        s(&svc["id"]),
        table(&["Option", "Value"], &rows)
    ))
}

/// `debug:container --tag NAME`
pub fn tagged(m: &Value, name: &str) -> String {
    let mut rows: Vec<(i64, Vec<String>)> = Vec::new();
    for svc in services_of(m) {
        for t in svc["tags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["name"] == name)
        {
            let attrs = t["attributes"].as_object().map(|o| {
                o.iter()
                    .map(|(k, v)| format!("{k}: {}", s(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            rows.push((
                t["priority"].as_i64().unwrap_or(0),
                vec![s(&svc["id"]), s(&t["priority"]), attrs.unwrap_or_default()],
            ));
        }
    }
    rows.sort_by_key(|(p, _)| std::cmp::Reverse(*p));
    let rows: Vec<Vec<String>> = rows.into_iter().map(|(_, r)| r).collect();
    format!(
        "{}Services tagged \"{name}\"\n{}",
        title(m, "Container"),
        table(&["Service ID", "Priority", "Attributes"], &rows)
    )
}

/// `debug:container --parameters`
pub fn parameters(m: &Value) -> String {
    let rows: Vec<Vec<String>> = m["parameters"]
        .as_object()
        .map(|o| {
            o.iter()
                .map(|(k, v)| vec![k.clone(), v.to_string()])
                .collect()
        })
        .unwrap_or_default();
    format!(
        "{}{}",
        title(m, "Container Parameters"),
        table(&["Parameter", "Value"], &rows)
    )
}

/// `debug:autowiring [QUERY]`
pub fn autowiring(m: &Value, query: Option<&str>) -> String {
    let q = query.map(str::to_lowercase);
    let mut out = title(m, "Autowirable Types");
    out.push_str("\nThe following types can be used as constructor arguments when autowiring:\n");
    let mut shown = 0;
    for entry in m["autowiring"].as_array().into_iter().flatten() {
        let ty = s(&entry["type"]);
        let line = match &entry["target"] {
            Value::Null => format!("\n {ty}\n     -> {}", s(&entry["service"])),
            t => format!(
                "\n #[target(\"{}\")] {ty}\n     -> {}",
                s(t),
                s(&entry["service"])
            ),
        };
        if q.as_ref().is_none_or(|q| line.to_lowercase().contains(q)) {
            out.push_str(&line);
            shown += 1;
        }
    }
    if shown == 0 {
        out.push_str(&format!(
            "\n No autowirable types match \"{}\".",
            query.unwrap_or("")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta() -> Value {
        json!({
            "version": 1, "crate": "blog", "environment": "dev",
            "aliases": { "blog::T": "blog::Smtp", "blog::T fast": "blog::Smtp" },
            "parameters": { "app.name": "Blog", "port": 80 },
            "services": [
                { "id": "blog::Mailer", "class": "blog::Mailer", "getter": "mailer", "public": true, "shared": true,
                  "synthetic": false, "constructor": "crate::Mailer::new()",
                  "arguments": [{ "name": "t", "type": "Arc<dyn T>", "value": "@blog::Smtp" }],
                  "calls": [{ "method": "set_log", "arguments": [{ "name": "l", "type": "Arc<Log>", "value": "@blog::Log" }] }],
                  "configurator": null, "tags": [], "decorates": null },
                { "id": "blog::Smtp", "class": "blog::Smtp", "getter": "smtp", "public": false, "shared": false,
                  "synthetic": false, "constructor": "crate::Smtp (unit struct)", "arguments": [], "calls": [],
                  "configurator": null, "decorates": { "target": "blog::T", "priority": 5, "on_invalid": "ignore" },
                  "tags": [{ "name": "mail", "priority": 3, "attributes": { "key": "smtp" } }] }
            ],
            "autowiring": [
                { "type": "Arc<blog::Mailer>", "service": "blog::Mailer", "target": null },
                { "type": "Arc<dyn blog::T>", "service": "blog::Smtp", "target": null },
                { "type": "Arc<dyn blog::T>", "service": "blog::Smtp", "target": "fast" }
            ]
        })
    }

    #[test]
    fn table_layout() {
        let t = table(&["A", "Long header"], &[vec!["x".into(), "1\n2".into()]]);
        assert_eq!(t, " --- -------------\n  A   Long header\n --- -------------\n  x   1\n      2\n --- -------------");
    }

    #[test]
    fn service_list_hides_private_by_default() {
        let out = services(&meta(), false);
        assert!(out.starts_with("Weld Container Services (crate \"blog\", environment \"dev\")"));
        assert!(out.contains("blog::Mailer") && !out.contains("blog::Smtp"));
        assert!(out.contains("1 service(s) shown, 2 alias(es)"));
        let all = services(&meta(), true);
        let line = all.lines().find(|l| l.contains("blog::Smtp")).unwrap();
        assert!(
            line.contains("smtp()") && line.ends_with("private, not shared"),
            "{line}"
        );
    }

    #[test]
    fn service_details_and_search() {
        let out = service(&meta(), "mailer").unwrap();
        assert!(out.starts_with("Information for Service \"blog::Mailer\""));
        assert!(out.contains("t: Arc<dyn T> = @blog::Smtp"));
        assert!(out.contains("set_log(l: Arc<Log> = @blog::Log)"));
        let smtp = service(&meta(), "blog::Smtp").unwrap();
        assert!(
            smtp.contains("mail (priority: 3, key: smtp)")
                && smtp.contains("blog::T (priority 5, on_invalid ignore)")
        );
        assert_eq!(
            service(&meta(), "nope").unwrap_err(),
            "No services found that match \"nope\"."
        );
        assert!(service(&meta(), "blog::")
            .unwrap_err()
            .starts_with("Several services match"));
    }

    #[test]
    fn tags_parameters_and_autowiring() {
        assert!(tagged(&meta(), "mail").contains("blog::Smtp   3          key: smtp"));
        assert!(parameters(&meta()).contains("app.name    \"Blog\""));
        let aw = autowiring(&meta(), None);
        assert!(aw.contains("\n Arc<dyn blog::T>\n     -> blog::Smtp"));
        assert!(aw.contains("#[target(\"fast\")] Arc<dyn blog::T>"));
        assert!(!autowiring(&meta(), Some("mailer")).contains("dyn blog::T"));
        assert!(autowiring(&meta(), Some("zzz")).contains("No autowirable types match \"zzz\"."));
    }
}
