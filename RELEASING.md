# Release checklist

Baton is consumed from source. The probe ZIP is a development fixture.
All Cargo packages have `publish = false`. The [check workflow](.github/workflows/check.yml)
only builds and tests.

## Review a candidate

- Start from a clean checkout of the candidate. Record `git rev-parse HEAD`.
  Review the diff, tracked files and, before first publication, the history
  that will become visible. Check attribution and distribution permissions
  for [adapted code and dependencies](docs/CREDITS.md).
- Review the [changelog](CHANGELOG.md), crate versions, minimum Rust version,
  ABI tag, Blender manifest and [version boundaries](docs/INTEGRATION.md#embed-baton).
  Check [adapter and wheel compatibility](docs/TRANSACTIONS.md#compatibility)
  even when the exchange version stays the same. Document incompatible changes.
- Run the [local checks](CONTRIBUTING.md#local-checks) from the clean tree.
  Confirm the Linux and Windows jobs pass on the same revision. Inspect
  `dist/baton_probe.zip` and its generated notices. The package tests check
  the native module for absolute Windows drive paths. Check that the README
  example and local documentation links work in a source export.
- Run the [isolated probe](docs/INTEGRATION.md#run-the-probe) on both Blender
  versions and record exact versions and outcomes. Run the relevant profiles
  for changes to capture, packing or application. Revisit [coexistence](example/COEXISTENCE.md)
  when changing module registration or imports.
- For changes to the [deform reader](docs/INTEGRATION.md#native-deform-reader),
  record the exact build identifiers. Check native and fallback paths,
  UI recovery and failure handling on each qualified host.
- Check the reporting route in [SECURITY.md](SECURITY.md) and repository
  description, license, default branch and Actions settings. Confirm the
  public README links and badge after the workflow is on the default branch.

## Publish the reviewed source

Treat repository visibility, tagging and publication as separate maintainer
decisions. For an approved release, date the changelog, rerun checks on the
final commit and tag that commit. Include its full ID, supported environments,
known limits and migration notes in the release notes. Consumers should pin
both the crate and adapter to that revision.

If distributing a binary separately, review the final archive, license
materials and corresponding source, and record its SHA-256 digest. The
probe alone provides no production UI or consumer compatibility guarantee.
