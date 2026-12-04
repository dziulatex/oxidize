//! Twig from Rust: `ctx.render("page.html.twig", &context)`.

use crate::{Ctx, ServiceError};
use serde::Serialize;

impl Ctx<'_> {
    /// Renders a template with the app's Twig environment (globals, extensions and
    /// `#[rust_fn]` filters included). `context` must serialize to a map (or `()`).
    pub fn render<C: Serialize + ?Sized>(
        &self,
        template: &str,
        context: &C,
    ) -> Result<String, ServiceError> {
        let context = match crate::ctx::encode(context)? {
            serde_json::Value::Null => serde_json::json!({}),
            serde_json::Value::Object(map) => serde_json::Value::Object(map),
            other => {
                return Err(ServiceError::Codec(format!(
                    "a Twig context must be a map, got {other}"
                )))
            }
        };
        let out = self.state_op("twig.render", vec![template.into(), context])?;
        out.as_str()
            .map(str::to_owned)
            .ok_or_else(|| ServiceError::Codec("twig.render did not return a string".into()))
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::FakeState;
    use crate::{Ctx, ServiceError};
    use serde_json::json;

    #[test]
    fn renders_through_the_state_op() {
        let fake = FakeState::new(|_, args| {
            Ok(json!(format!(
                "<h1>{}</h1>",
                args[1]["title"].as_str().unwrap_or("")
            )))
        });
        let ctx = Ctx::new(&fake);
        #[derive(serde::Serialize)]
        struct Page<'a> {
            title: &'a str,
        }
        assert_eq!(
            ctx.render("page.html.twig", &Page { title: "Hi" }).unwrap(),
            "<h1>Hi</h1>"
        );
        assert_eq!(
            fake.calls(),
            vec![(
                "twig.render".to_string(),
                vec![json!("page.html.twig"), json!({ "title": "Hi" })]
            )]
        );
        ctx.render("empty.html.twig", &()).unwrap();
        assert_eq!(fake.calls()[1].1[1], json!({}));
    }

    #[test]
    fn rejects_non_map_contexts_and_reports_errors() {
        let fake = FakeState::new(|_, _| {
            Err(ServiceError::Call {
                id: "php.state".into(),
                method: "twig.render".into(),
                message: "Twig\\Error\\LoaderError: Unable to find template".into(),
            })
        });
        let ctx = Ctx::new(&fake);
        assert!(
            matches!(ctx.render("x", &[1, 2]), Err(ServiceError::Codec(m)) if m.contains("must be a map"))
        );
        assert!(ctx
            .render("missing.html.twig", &())
            .unwrap_err()
            .to_string()
            .contains("Unable to find template"));
    }
}
