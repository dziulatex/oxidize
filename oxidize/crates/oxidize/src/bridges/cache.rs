//! Symfony cache pools from Rust: `ctx.cache("cache.app")`.

use crate::{Ctx, ServiceError};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

/// A Symfony cache pool (`cache.app`, `cache.app.taggable`, custom pools). Values
/// are stored as plain data (what `serde_json` produces).
pub struct Cache<'c, 'a> {
    ctx: &'c Ctx<'a>,
    pool: String,
}

impl<'a> Ctx<'a> {
    /// The cache pool with service id `pool`.
    pub fn cache(&self, pool: &str) -> Cache<'_, 'a> {
        Cache {
            ctx: self,
            pool: pool.to_string(),
        }
    }
}

fn ttl_value(ttl: Option<Duration>) -> Value {
    ttl.map_or(Value::Null, |d| json!(d.as_secs()))
}

impl Cache<'_, '_> {
    fn op(&self, op: &str, mut args: Vec<Value>) -> Result<Value, ServiceError> {
        args.insert(0, Value::String(self.pool.clone()));
        self.ctx.state_op(op, args)
    }

    /// The cached value, or `None` on a miss.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, ServiceError> {
        let out = self.op("cache.get", vec![key.into()])?;
        if out["hit"].as_bool() != Some(true) {
            return Ok(None);
        }
        serde_json::from_value(out["value"].clone())
            .map(Some)
            .map_err(|e| {
                ServiceError::Codec(format!(
                    "cache item \"{key}\" of pool \"{}\": {e}",
                    self.pool
                ))
            })
    }

    /// Stores `value`; `ttl: None` = no expiry (the pool's default lifetime applies).
    pub fn set<T: Serialize + ?Sized>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<Duration>,
    ) -> Result<(), ServiceError> {
        self.set_tagged(key, value, ttl, &[])
    }

    /// Stores `value` with tags; the pool must be tag-aware (e.g. `cache.app.taggable`).
    pub fn set_tagged<T: Serialize + ?Sized>(
        &self,
        key: &str,
        value: &T,
        ttl: Option<Duration>,
        tags: &[&str],
    ) -> Result<(), ServiceError> {
        self.op(
            "cache.set",
            vec![
                key.into(),
                crate::ctx::encode(value)?,
                ttl_value(ttl),
                json!(tags),
            ],
        )
        .map(|_| ())
    }

    /// Removes an item; `true` when the pool reports success.
    pub fn delete(&self, key: &str) -> Result<bool, ServiceError> {
        Ok(self
            .op("cache.delete", vec![key.into()])?
            .as_bool()
            .unwrap_or(false))
    }

    /// Invalidates every item carrying one of `tags` (tag-aware pools only).
    pub fn invalidate_tags(&self, tags: &[&str]) -> Result<bool, ServiceError> {
        Ok(self
            .op("cache.invalidate_tags", vec![json!(tags)])?
            .as_bool()
            .unwrap_or(false))
    }

    /// Empties the pool.
    pub fn clear(&self) -> Result<bool, ServiceError> {
        Ok(self
            .ctx
            .state_op("cache.clear", vec![Value::String(self.pool.clone())])?
            .as_bool()
            .unwrap_or(false))
    }

    /// The cached value, or `compute()` stored with `ttl` on a miss. Not atomic:
    /// concurrent misses may compute twice (Symfony's `get()` with a callback has
    /// stampede protection; it cannot call back into Rust).
    pub fn get_or_compute<T, F>(
        &self,
        key: &str,
        ttl: Option<Duration>,
        compute: F,
    ) -> Result<T, ServiceError>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce() -> T,
    {
        if let Some(v) = self.get(key)? {
            return Ok(v);
        }
        let v = compute();
        self.set(key, &v, ttl)?;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeState;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// A fake pool in memory, keyed by (pool, key).
    fn fake() -> FakeState {
        let store: Mutex<HashMap<(String, String), Value>> = Mutex::new(HashMap::new());
        FakeState::new(move |op, args| {
            let mut s = store.lock().unwrap();
            let k = || {
                (
                    args[0].as_str().unwrap().to_string(),
                    args[1].as_str().unwrap_or("").to_string(),
                )
            };
            Ok(match op {
                "cache.get" => match s.get(&k()) {
                    Some(v) => json!({ "hit": true, "value": v }),
                    None => json!({ "hit": false, "value": null }),
                },
                "cache.set" => {
                    s.insert(k(), args[2].clone());
                    json!(true)
                }
                "cache.delete" => json!(s.remove(&k()).is_some()),
                "cache.clear" => {
                    s.clear();
                    json!(true)
                }
                _ => json!(true),
            })
        })
    }

    #[test]
    fn get_set_delete_clear() {
        let f = fake();
        let ctx = Ctx::new(&f);
        let cache = ctx.cache("cache.app");
        assert_eq!(cache.get::<u32>("n").unwrap(), None);
        cache
            .set("n", &5u32, Some(Duration::from_secs(60)))
            .unwrap();
        assert_eq!(cache.get::<u32>("n").unwrap(), Some(5));
        assert!(cache.delete("n").unwrap());
        cache.set("m", &1u8, None).unwrap();
        assert!(cache.clear().unwrap());
        assert_eq!(cache.get::<u8>("m").unwrap(), None);
        let calls = f.calls();
        assert_eq!(
            calls[1].1,
            vec![
                json!("cache.app"),
                json!("n"),
                json!(5),
                json!(60),
                json!([])
            ]
        );
        assert_eq!(calls[4].1[3], Value::Null, "no TTL");
        assert!(cache.get::<String>("m").unwrap().is_none());
    }

    #[test]
    fn get_or_compute_computes_once() {
        let f = fake();
        let ctx = Ctx::new(&f);
        let cache = ctx.cache("cache.app");
        let mut runs = 0;
        let a: Vec<u32> = cache
            .get_or_compute("k", None, || {
                runs += 1;
                vec![1, 2]
            })
            .unwrap();
        let b: Vec<u32> = cache
            .get_or_compute("k", None, || {
                runs += 1;
                vec![9]
            })
            .unwrap();
        assert_eq!((a, b, runs), (vec![1, 2], vec![1, 2], 1));
    }

    #[test]
    fn tags_and_decode_errors() {
        let f = fake();
        let ctx = Ctx::new(&f);
        let cache = ctx.cache("cache.app.taggable");
        cache.set_tagged("p", "x", None, &["products"]).unwrap();
        cache.invalidate_tags(&["products"]).unwrap();
        let calls = f.calls();
        assert_eq!(calls[0].1[4], json!(["products"]));
        assert_eq!(
            calls[1],
            (
                "cache.invalidate_tags".to_string(),
                vec![json!("cache.app.taggable"), json!(["products"])]
            )
        );
        assert!(
            matches!(cache.get::<u32>("p"), Err(ServiceError::Codec(m)) if m.contains("cache item \"p\""))
        );
    }
}
