# Contributing to Baton

Baton handles Blender capture, owned Rust data, checked edits and extension
packaging. Keep matching, projection, file formats, normalization rules and
user interaction in the consuming extension.

## Where a change belongs

| Responsibility | Code |
| --- | --- |
| Snapshot metadata, geometry, group and weight validation | [Rust core](src/lib.rs) |
| Approved group prefixes, weight deltas and expected rows | [Edit](src/edit.rs) |
| Journal validation, packed stages and temporary lookup index | [Recovery progress](src/edit/progress.rs) |
| Python exchange columns and bounded comparison | [Buffers](src/python/buffers.rs) |
| Live reader selection, RNA iteration and sparse packing | [Rows](src/python/rows.rs) |
| Python types, diagnostics and packed write batches | [PyO3 bridge](src/python.rs) |
| Build eligibility, Blender layout and Windows copies | [Deform reader](deform/src/lib.rs), [layout](deform/src/layout.rs), [memory](deform/src/memory.rs) |
| Scene capture, graph boundaries, write journal, ownership and recovery | [Single-file adapter](python/baton.py) |

Keep comparison rules in the core. Readers supply complete rows in vertex
order. Only an unavailable reader can hand off to RNA before any rows have
been consumed. Keep layout offsets and Blender addresses inside the deform
crate. See the [build qualification steps](docs/INTEGRATION.md#native-deform-reader).

## Local checks

Use Rust 1.95 or later with rustfmt and Clippy. Python 3.11 or later runs
the source checks. The core suite needs no Blender installation.

```sh
cargo fmt --all -- --check
cargo test --locked
cargo run --locked --example checked_edit
cargo clippy --locked --all-targets -- -D warnings
cargo doc --locked --no-deps
python tools/check_docs.py
```

For the optional bridge and probe, follow the [Windows setup](docs/INTEGRATION.md#run-the-probe)
to populate the Cargo cache. Run these additional checks in PowerShell.

```powershell
$env:RUSTDOCFLAGS = "-D warnings -D missing-docs"
cargo test --workspace --locked --offline
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo doc --workspace --all-features --no-deps --locked --offline
python tools/package.py
python tools/test_package.py
python tools/check.py $env:BLENDER_45 $env:BLENDER_51
```

Open `target/doc/baton/index.html` for the local API reference. The
[workflow](.github/workflows/check.yml) checks the core on Linux and
the bridge and archive on Windows. The live Blender checks run separately.

## Choosing tests

| Change | Evidence to include |
| --- | --- |
| Snapshot fields or conversions | [Contract tests](tests/contract.rs) for valid, malformed and stale inputs, plus updated [exchange documentation](docs/CONTRACT.md) |
| Write or recovery behavior | [Prefix recovery tests](tests/recovery.rs) and [live writes](tools/live.py) and [multi-mesh recovery](tools/transactions.py) with both readers |
| Adapter or native packaging | ZIP checks and fresh-profile runs on both Blender versions |
| Performance | A reproducible workload and the affected stage before and after, using the [profile commands](docs/INTEGRATION.md#reproduce-the-profiles) |

Use small synthetic fixtures. Keep personal paths, real assets, built wheels
and Blender profiles out of submissions. For a bug report, include the
revision, OS, Blender and Python versions, steps, diagnostic code and expected
result. Follow the [security policy](SECURITY.md) for sensitive reports.

Before opening a change, run `git diff --check` and summarize behavior,
compatibility and tests. Include attribution for adapted code. Update the
[changelog](CHANGELOG.md) for user-visible changes.
