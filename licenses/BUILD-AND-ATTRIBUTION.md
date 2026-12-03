# not-aim-xbox-port v2.03

The Windows x64 renderer is based on trustno1-coder/VIctory-NVIDIA, revision `22c6be2e7653dcac422f06f143002a57616dd912`, with local graphics/input/performance changes from not-aim/porch-quality revision `d9040c6` and the v2.03 portable release integration. The renderer is distributed under GPL-3.0-or-later. The renderer source archive contains the corresponding Rust sources, Cargo.lock, vendored dependency sources and component notices. See the repository LICENSE and individual dependency notices. The Windows launcher and its source are alongside this source archive.

The local graphics work integrates screen-probe and material plane handling from Op-lite/not-aim, vegetation material binding from Foxhound, BC7 table rotation and dictionary fixes adapted from VIstatik, native shader-cache keys, CPU buffer comparison, PSO warming and keyboard/mouse controls. This release adds the external BCPack table reader, selected output modes, and the minidump-handling path from not-aim v2.02. The NVIDIA integration is based on trust/Foxhound. Existing component copyright notices are retained.

[Trust upstream](https://github.com/trustno1-coder/VIctory-NVIDIA) · [Foxhound](https://github.com/readmet3xt-lab/foxhound) · [Op-lite](https://github.com/Op-lite/victory-scarlett)

Version 2.03.3 adapts the built-in AMD FidelityFX FSR 3 frame interpolation path from trustno1-coder/VIctory-NVIDIA. The FSR 3 module and native probe were adapted from commit de411dd3bec3808c8e228721019ad3823d684175. The v2026.11.30.03 reference build (e1251c3199465565147711887351d80359162bb0) was used to verify behavior. Local changes integrate the not-aim presentation path, shutdown and interpolation callback counters. The launcher retrieves the signed FidelityFX SDK 2.4.0 runtime from AMD. Source and component notices accompany the installed program.

## Build on Windows x64

Extract the renderer source ZIP to a new folder. Install Rust 1.98.1, the x86_64-pc-windows-msvc toolchain, Visual Studio C++ Build Tools and a Windows SDK. From a developer shell with cargo on PATH, run the following in the source directory.

```powershell
.\build-port.ps1
.\target\release\victory.exe --version
```

The script builds the shipped release profile offline with the locked vendored registry sources. For the GUI, extract the outer release and run `source\launcher\build.cmd` using the Visual Studio Build Tools. See `port` for the launch scripts. Supply a compatible copy of the game and the external BCPack tables. The supported table file is 77,982 bytes, SHA-256 `1f1d4760419202bb5672f0c428ce51e456b5d08fbaec8f371d043fd94e01c36b`. The decoder reads it through VICTORY_BCPACK_TABLES. NVIDIA Streamline components are obtained separately by the launcher.
