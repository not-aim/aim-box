# Attribution and source provenance

This publication imports the local not-aim-xbox-port v2.03 renderer source snapshot and subsequent local graphics, resource-lifetime, keyboard HUD and controller changes. The port is GPL-3.0-or-later. Existing source and dependency notices are retained.

The imported build documentation identifies these upstream sources:

- trustno1-coder/VIctory-NVIDIA, revision 22c6be2e7653dcac422f06f143002a57616dd912: https://github.com/trustno1-coder/VIctory-NVIDIA
- not-aim/porch-quality, revision d9040c6: https://github.com/not-aim/porch-quality
- Foxhound: https://github.com/readmet3xt-lab/foxhound
- Op-lite: https://github.com/Op-lite/victory-scarlett
- BC7 format fixes adapted from VIstatik, as recorded by the imported distribution.
- Keyboard, mouse, keyboard HUD and PlayStation HID integration adapted from VIctory-NVIDIA-Reloaded, revision d9d1edc9336f01974814fe65ae8056a48035e0cc: https://github.com/ItsYungFlexer/VIctory-NVIDIA-Reloaded

The included binary is the local experimental renderer build, not a separately verified stable release. Corresponding modified sources and vendored build dependencies accompany it in this repository. No proprietary SDK runtime, external BCPack table, user dump, save, shader cache or diagnostic capture is included.

See LICENSE, vendor package licenses and licenses/ for component terms. The original repository scaffold license is retained separately and does not relicense upstream components.