//! Doctrine DBAL from Rust: `ctx.dbal()`. SQL runs on the app's `Connection`, so in
//! mode A it shares Doctrine's connection and its open transaction.
//!
//! Mode B: each call is its own internal request to PHP, so a transaction cannot
//! span calls; `transaction()` fails there with an explanation (`execute` and
//! `fetch_all` work, each in autocommit).

use crate::{Ctx, ServiceError};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};

/// The DBAL connection of the host app.
pub struct Dbal<'c, 'a> {
    ctx: &'c Ctx<'a>,
}

impl<'a> Ctx<'a> {
    pub fn dbal(&self) -> Dbal<'_, 'a> {
        Dbal { ctx: self }
    }
}

/// `()` → no parameters, a tuple/`Vec` → positional (`?`), a struct/map → named (`:name`).
fn params<P: Serialize + ?Sized>(p: &P) -> Result<Value, ServiceError> {
    Ok(match crate::ctx::encode(p)? {
        Value::Null => Value::Array(vec![]),
        v @ (Value::Array(_) | Value::Object(_)) => v,
        single => Value::Array(vec![single]),
    })
}

impl Dbal<'_, '_> {
    /// Runs a statement; returns the number of affected rows.
    pub fn execute<P: Serialize + ?Sized>(
        &self,
        sql: &str,
        params: &P,
    ) -> Result<u64, ServiceError> {
        let out = self
            .ctx
            .state_op("dbal.execute", vec![sql.into(), self::params(params)?])?;
        out.as_u64()
            .ok_or_else(|| ServiceError::Codec("dbal.execute did not return a row count".into()))
    }

    /// Runs a query; every row is decoded into `T` (columns by name).
    pub fn fetch_all<T: DeserializeOwned, P: Serialize + ?Sized>(
        &self,
        sql: &str,
        params: &P,
    ) -> Result<Vec<T>, ServiceError> {
        let out = self
            .ctx
            .state_op("dbal.fetch_all", vec![sql.into(), self::params(params)?])?;
        serde_json::from_value(out)
            .map_err(|e| ServiceError::Codec(format!("rows of `{sql}`: {e}")))
    }

    /// The first row, if any.
    pub fn fetch_one<T: DeserializeOwned, P: Serialize + ?Sized>(
        &self,
        sql: &str,
        params: &P,
    ) -> Result<Option<T>, ServiceError> {
        Ok(self.fetch_all(sql, params)?.into_iter().next())
    }

    /// Whether a transaction is open on the connection (e.g. started by PHP code).
    pub fn in_transaction(&self) -> Result<bool, ServiceError> {
        Ok(self
            .ctx
            .state_op("dbal.in_transaction", vec![])?
            .as_bool()
            .unwrap_or(false))
    }

    /// Runs `f` in a transaction: committed when it returns `Ok`, rolled back on
    /// `Err` or panic. Nested inside a PHP transaction it becomes a savepoint
    /// (Doctrine's nesting). Not available in mode B.
    pub fn transaction<R, E, F>(&self, f: F) -> Result<R, E>
    where
        E: From<ServiceError>,
        F: FnOnce(&Self) -> Result<R, E>,
    {
        self.ctx.state_op("dbal.begin", vec![])?;
        match catch_unwind(AssertUnwindSafe(|| f(self))) {
            Ok(Ok(r)) => {
                self.ctx.state_op("dbal.commit", vec![])?;
                Ok(r)
            }
            Ok(Err(e)) => {
                self.ctx.state_op("dbal.rollback", vec![])?;
                Err(e)
            }
            Err(panic) => {
                let _ = self.ctx.state_op("dbal.rollback", vec![]);
                resume_unwind(panic)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::FakeState;
    use crate::{Ctx, ServiceError};
    use serde_json::{json, Value};

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Note {
        id: u32,
        text: String,
    }

    fn fake() -> FakeState {
        FakeState::new(|op, _| {
            Ok(match op {
                "dbal.execute" => json!(1),
                "dbal.fetch_all" => json!([{ "id": 1, "text": "a" }]),
                "dbal.in_transaction" => json!(false),
                _ => json!(0),
            })
        })
    }

    #[test]
    fn params_rows_and_counts() {
        let f = fake();
        let ctx = Ctx::new(&f);
        let db = ctx.dbal();
        assert_eq!(
            db.execute("INSERT INTO notes (text) VALUES (?)", &("a",))
                .unwrap(),
            1
        );
        assert_eq!(
            db.fetch_all::<Note, _>("SELECT * FROM notes WHERE text = :t", &json!({ "t": "a" }))
                .unwrap(),
            vec![Note {
                id: 1,
                text: "a".into()
            }]
        );
        assert_eq!(
            db.fetch_one::<Note, _>("SELECT * FROM notes", &())
                .unwrap()
                .unwrap()
                .id,
            1
        );
        assert!(!db.in_transaction().unwrap());
        let args: Vec<Value> = f
            .calls()
            .into_iter()
            .map(|(_, a)| a.get(1).cloned().unwrap_or(Value::Null))
            .collect();
        assert_eq!(args[..3], [json!(["a"]), json!({ "t": "a" }), json!([])]);
        assert!(db.fetch_all::<u8, _>("SELECT", &()).is_err());
    }

    #[test]
    fn transaction_commits_rolls_back_and_survives_panics() {
        let f = fake();
        let ctx = Ctx::new(&f);
        let ok: Result<u8, ServiceError> =
            ctx.dbal().transaction(|db| db.execute("X", &()).map(|_| 7));
        assert_eq!(ok.unwrap(), 7);
        let err: Result<(), ServiceError> = ctx
            .dbal()
            .transaction(|_| Err(ServiceError::Codec("stop".into())));
        assert!(err.is_err());
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<(), ServiceError> = ctx.dbal().transaction(|_| panic!("boom"));
        }));
        assert!(panicked.is_err());
        assert_eq!(
            f.ops(),
            [
                "dbal.begin",
                "dbal.execute",
                "dbal.commit",
                "dbal.begin",
                "dbal.rollback",
                "dbal.begin",
                "dbal.rollback"
            ]
        );
    }

    #[test]
    fn begin_failure_does_not_run_the_closure() {
        let f = FakeState::new(|_, _| {
            Err(ServiceError::Call {
                id: "php.state".into(),
                method: "dbal.begin".into(),
                message: "mode B".into(),
            })
        });
        let ctx = Ctx::new(&f);
        let mut ran = false;
        let r: Result<(), ServiceError> = ctx.dbal().transaction(|_| {
            ran = true;
            Ok(())
        });
        assert!(r.unwrap_err().to_string().contains("mode B") && !ran);
    }
}
