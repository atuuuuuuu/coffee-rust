# Third party software

| Part | Licence | Source |
|---|---|---|
| eframe, egui | MIT or Apache-2.0 | https://github.com/emilk/egui |
| Fonts built into egui (epaint_default_fonts) | (MIT or Apache-2.0), OFL 1.1, Ubuntu Font Licence 1.0 | https://github.com/emilk/egui |
| wgpu | MIT or Apache-2.0 | https://github.com/gfx-rs/wgpu |
| rawler (camera RAW files) | LGPL-2.1 | https://github.com/dnglab/dnglab |
| image | MIT or Apache-2.0 | https://github.com/image-rs/image |
| rayon | MIT or Apache-2.0 | https://github.com/rayon-rs/rayon |
| rfd (file dialogs) | MIT | https://github.com/PolyMeilex/rfd |
| cpal (audio) | Apache-2.0 | https://github.com/RustAudio/cpal |
| ab_glyph (text) | Apache-2.0 | https://github.com/alexheretic/ab-glyph |
| serde, serde_json | MIT or Apache-2.0 | https://github.com/serde-rs |
| FFmpeg 8.0 (separate program inside the Mac app) | LGPL-2.1 or later | https://ffmpeg.org/releases/ffmpeg-8.0.tar.xz |
| Inter, Playfair Display, Caveat, Courier Prime | SIL OFL 1.1 | https://fonts.google.com |

Font licence texts are in `assets/fonts/`. The exact versions of all Rust crates, including indirect ones, are in `Cargo.lock`. The Mac app carries the FFmpeg licence and configure line in `Contents/Resources/licences`.
