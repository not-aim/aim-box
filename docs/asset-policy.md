# Asset policy

Do not commit proprietary title executables, archives, assets, extracted tables, shader containers, caches, captures, saves or crash dumps. User-supplied data and all derived runtime output must stay outside the source tree. Runtime path checks enforce that separation.

The repository distributes port source code, third-party build dependencies with their licenses, and the port executable built from the accompanying sources. External proprietary runtime components and BCPack tables are not included. Supply required external components yourself only where you have the necessary rights.

The inherited `cargo xtask policy` text-source checker is a development aid. Its original small-text allowlist does not cover this distribution's vendored dependencies, license HTML or host executable; it is not a complete distribution audit. The old BCPack-table exception in that checker is historical; no such table is shipped here.