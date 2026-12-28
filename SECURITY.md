# Reporting a security issue

Use **Report a vulnerability** on [Baton's Security page](https://github.com/tonewright/baton/security)
when available. Otherwise, contact a maintainer privately or open an issue
asking only for a private contact. Anyone with repository access can read
issue text. Keep sensitive details out of public issues, patches and logs.

Include the affected revision, platform, Blender and Python versions,
impact and a minimal synthetic reproduction. Remove identifying paths,
credentials and private assets. During development, identify the exact
commit used for both the Rust crate and Python adapter.

## Trust boundaries

A Blender extension executes Python and native code with the user's
permissions. Install builds you trust. Isolated test profiles protect
preferences and keep tests repeatable. They provide no OS sandbox.

The [exchange contract](docs/CONTRACT.md) assumes cooperating in-process
callers and stable buffers during copying. Validation covers the documented
snapshot fields. Keep other dependencies under host control. If Baton reports
`rollback_failed` or `creation_failed`, stop writing and inspect the scene
before saving. See [recovery reports](docs/TRANSACTIONS.md#failure-and-recovery).
