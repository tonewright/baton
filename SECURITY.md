# Reporting a security issue

On the [Security page](https://github.com/tonewright/baton/security), choose **Report a vulnerability**.
If the button is unavailable, follow
[Tonewright’s reporting instructions](https://github.com/tonewright/.github/blob/main/SECURITY.md) to request a private contact.
Keep sensitive details out of public issues, patches and logs.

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
