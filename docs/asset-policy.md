# Asset policy

Do not commit proprietary title executables, archives, assets, extracted tables, shader containers, caches, captures, saves or crash dumps. User-supplied data and all derived runtime output must stay outside the source tree. Runtime path checks enforce that separation.

The repository distributes port source code, third-party build dependencies with their licenses, and the port executable built from the accompanying sources. External proprietary runtime components and BCPack tables are not included. Supply required external components yourself only where you have the necessary rights.

The inherited `cargo xtask policy` text-source checker is a development aid. Its original small-text allowlist does not cover this distribution's vendored dependencies, license HTML or host executable; it is not a complete distribution audit. The old BCPack-table exception in that checker is historical; no such table is shipped here.

## Contributions and releases

For code, test fixtures and binaries, record the upstream revision or author, the applicable license, and any notices that must accompany redistribution. Use homebrew or synthetic fixtures that can be shared under documented terms. Check the contents of installers, release archives and their download scripts as well as the Git tree. Exclude leaked game or SDK material, access keys and download links for unauthorized copies. When the rights to an item are unclear, leave it out of the release until the maintainers can verify its provenance.

## Rights-holder inquiries

For a question about a specific item, send the maintainers its repository URL, path, commit or release version, identify the work concerned and describe the issue. A public [maintainer issue](https://github.com/not-aim/aim-box/issues) is available for information that can be shared publicly. For a formal copyright notice about content hosted by GitHub, use [GitHub’s reporting process](https://docs.github.com/en/site-policy/content-removal-policies/submitting-content-removal-requests). The maintainers will review the identified item and apply any necessary correction to the repository, affected releases and the project mirror.
