# Fuzz targets

cargo-fuzz (libFuzzer) targets for the places where untrusted bytes meet parsing
or raw memory. Nightly Rust only, so the crate is outside the `oxidize`
workspace and runs in Docker:

```bash
make oxidize-fuzz                                   # every target, FUZZ_SECONDS each (default 60)
make oxidize-fuzz FUZZ_TARGETS=router FUZZ_SECONDS=600 FUZZ_JOBS=4
```

| Target | What it feeds |
|---|---|
| `request_path` | the `/_oxidize` refusal, percent-decoding, `access_control` matching |
| `router` | the whole axum router (method, path, query, headers, body) with a fake PHP backend |
| `scope_frames` | the scope-opening decision and frame lines (nonce, sequence) |
| `fastcgi_records` | FastCGI record reading and CGI head parsing |
| `shared_segment` | shared-store slot logic over arbitrary segment bytes |
| `tree_de`, `tree_ser` | PHP value conversion (cycles, depth, serde round trips) |

New inputs go to `target/corpus/<target>` (ignored); `corpus/<target>` holds the
committed seeds. A crash stops the run with its input in `artifacts/<target>/`.
Every bug found gets a regression test in the normal test suites, not only a
fuzz artifact. A weekly GitHub Actions workflow (`.github/workflows/fuzz.yml`)
runs every target for five minutes.
