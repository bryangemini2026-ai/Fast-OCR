# Third-Party Licenses

MetroMark AI Windows x64 릴리스에 포함되는 Rust 크레이트 및 별도 배포·런타임 자산의 라이선스 목록이다. Rust 크레이트 목록은 `cargo +stable metadata --locked --filter-platform x86_64-pc-windows-msvc`에서 추출했다.

## 1. 로컬 OCR 모델·런타임·시스템 폰트

선택형 Windows 검출 가속에는 Microsoft.ML.OnnxRuntime.DirectML 1.24.4 (MIT)와 Microsoft.AI.DirectML 1.15.4 (Microsoft DirectML 소프트웨어 사용 조건)를 사용한다. 오프라인 포터블의 `assets/directml/`에 각 패키지의 라이선스와 고지를 함께 넣는다. 기존 CPU 런타임은 1.31.0이다. Ocr-Check는 별도 실행 파일이며 Rust 코드와 링크하지 않는다. 도구를 포함한 사내 빌드에는 Blood v0.0.29(MIT) 및 해당 제3자 고지를 함께 제공한다.

| 구성 요소 | 버전/출처 | 라이선스 | 비고 |
|---|---|---|---|
| ONNX Runtime (`onnxruntime.dll`) | 1.31.0 (Windows x64) | MIT | `local-assets`에 별도 배치 (SHA-256 검증) |
| PP-OCRv6 Small Det/Rec, PP-OCRv5 Korean Rec, PP-LCNet Textline Ori | PaddleOCR / ModelScope | Apache-2.0 | `scripts/prepare-ocr-assets.ps1`로 개발망에서 준비, 폐쇄망 반입 후 SHA-256 검증 |
| 맑은 고딕 (`malgun.ttf`) | Microsoft Windows 시스템 폰트 | Windows OS 내장 폰트 | 런타임 읽기 전용 로드(배포 번들·저장소 미포함) |

## 2. Rust 워크스페이스 의존 크레이트 (275개)

| 크레이트 | 버전 | 라이선스 |
|---|---|---|
| `ab_glyph` | 0.2.33 | Apache-2.0 |
| `ab_glyph_rasterizer` | 0.1.10 | Apache-2.0 |
| `accesskit` | 0.25.2 | MIT OR Apache-2.0 |
| `accesskit_consumer` | 0.39.3 | MIT OR Apache-2.0 |
| `accesskit_windows` | 0.35.3 | MIT OR Apache-2.0 |
| `accesskit_winit` | 0.34.3 | Apache-2.0 |
| `adler2` | 2.0.1 | 0BSD OR MIT OR Apache-2.0 |
| `ahash` | 0.8.17 | MIT OR Apache-2.0 |
| `aho-corasick` | 1.1.5 | Unlicense OR MIT |
| `aligned` | 0.4.3 | MIT OR Apache-2.0 |
| `aligned-vec` | 0.6.4 | MIT |
| `annotate-snippets` | 0.12.18 | MIT OR Apache-2.0 |
| `anstyle` | 1.0.15 | MIT OR Apache-2.0 |
| `anyhow` | 1.0.105 | MIT OR Apache-2.0 |
| `arboard` | 3.7.0 | MIT OR Apache-2.0 |
| `arg_enum_proc_macro` | 0.3.4 | MIT |
| `arraydeque` | 0.5.1 | MIT/Apache-2.0 |
| `arrayvec` | 0.7.9 | MIT OR Apache-2.0 |
| `as-slice` | 0.2.1 | MIT OR Apache-2.0 |
| `autocfg` | 1.5.2 | Apache-2.0 OR MIT |
| `av1-grain` | 0.2.5 | BSD-2-Clause |
| `avif-serialize` | 0.8.9 | BSD-3-Clause |
| `av-scenechange` | 0.14.1 | MIT |
| `base64` | 0.13.1 | MIT/Apache-2.0 |
| `bit_field` | 0.10.4 | MIT OR Apache-2.0 |
| `bitflags` | 2.13.2 | MIT OR Apache-2.0 |
| `bit-set` | 0.8.0 | Apache-2.0 OR MIT |
| `bitstream-io` | 4.10.0 | MIT/Apache-2.0 |
| `bit-vec` | 0.8.0 | Apache-2.0 OR MIT |
| `block-buffer` | 0.10.4 | MIT OR Apache-2.0 |
| `built` | 0.8.1 | MIT |
| `bumpalo` | 3.20.4 | MIT OR Apache-2.0 |
| `bytemuck` | 1.25.2 | Zlib OR Apache-2.0 OR MIT |
| `bytemuck_derive` | 1.12.1 | Zlib OR Apache-2.0 OR MIT |
| `byteorder-lite` | 0.1.0 | Unlicense OR MIT |
| `castaway` | 0.2.4 | MIT |
| `cfg_aliases` | 0.2.2 | MIT |
| `cfg-if` | 1.0.5 | MIT OR Apache-2.0 |
| `clipboard-win` | 5.5.0 | BSL-1.0 |
| `clipper2-rust` | 2.0.3 | BSL-1.0 |
| `color` | 0.3.3 | Apache-2.0 OR MIT |
| `color_quant` | 1.1.0 | MIT |
| `compact_str` | 0.9.1 | MIT |
| `core_detect` | 1.0.0 | MIT/Apache-2.0 |
| `cpufeatures` | 0.2.17 | MIT OR Apache-2.0 |
| `crc32fast` | 1.5.6 | MIT OR Apache-2.0 |
| `crossbeam-deque` | 0.8.8 | MIT OR Apache-2.0 |
| `crossbeam-epoch` | 0.9.21 | MIT OR Apache-2.0 |
| `crossbeam-utils` | 0.8.23 | MIT OR Apache-2.0 |
| `crypto-common` | 0.1.7 | MIT OR Apache-2.0 |
| `csv` | 1.4.0 | Unlicense/MIT |
| `csv-core` | 0.1.13 | Unlicense/MIT |
| `cursor-icon` | 1.2.0 | MIT OR Apache-2.0 OR Zlib |
| `daachorse` | 3.0.3 | MIT OR Apache-2.0 |
| `darling` | 0.20.11 | MIT |
| `darling_core` | 0.20.11 | MIT |
| `darling_macro` | 0.20.11 | MIT |
| `dary_heap` | 0.3.9 | MIT OR Apache-2.0 |
| `derive_builder` | 0.20.2 | MIT OR Apache-2.0 |
| `derive_builder_core` | 0.20.2 | MIT OR Apache-2.0 |
| `derive_builder_macro` | 0.20.2 | MIT OR Apache-2.0 |
| `digest` | 0.10.7 | MIT OR Apache-2.0 |
| `document-features` | 0.2.12 | MIT OR Apache-2.0 |
| `dpi` | 0.1.2 | Apache-2.0 AND MIT |
| `ecolor` | 0.38.1 | MIT OR Apache-2.0 |
| `eframe` | 0.38.1 | MIT OR Apache-2.0 |
| `egui` | 0.38.1 | MIT OR Apache-2.0 |
| `egui_glow` | 0.38.1 | MIT OR Apache-2.0 |
| `egui-winit` | 0.38.1 | MIT OR Apache-2.0 |
| `either` | 1.19.0 | MIT OR Apache-2.0 |
| `emath` | 0.38.1 | MIT OR Apache-2.0 |
| `encoding_rs` | 0.8.44 | (Apache-2.0 OR MIT) AND BSD-3-Clause |
| `encoding_rs_io` | 0.1.8 | MIT OR Apache-2.0 |
| `epaint` | 0.38.1 | MIT OR Apache-2.0 |
| `epaint_default_fonts` | 0.38.1 | (MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0 |
| `equator` | 0.4.2 | MIT |
| `equator-macro` | 0.4.2 | MIT |
| `error-code` | 3.4.0 | BSL-1.0 |
| `esaxx-rs` | 0.1.10 | Apache-2.0 |
| `euclid` | 0.22.14 | MIT OR Apache-2.0 |
| `exr` | 1.74.3 | BSD-3-Clause |
| `fancy-regex` | 0.17.0 | MIT |
| `fax` | 0.2.7 | MIT |
| `fdeflate` | 0.3.7 | MIT OR Apache-2.0 |
| `fearless_simd` | 1.3.0 | Apache-2.0 OR MIT |
| `fearless_simd_macros` | 0.1.0 | Apache-2.0 OR MIT |
| `flate2` | 1.1.11 | MIT OR Apache-2.0 |
| `fnv` | 1.0.7 | Apache-2.0 / MIT |
| `foldhash` | 0.2.0 | Zlib |
| `font-types` | 0.12.7 | MIT OR Apache-2.0 |
| `generic-array` | 0.14.7 | MIT |
| `getrandom` | 0.3.4 | MIT OR Apache-2.0 |
| `getrandom` | 0.4.4 | MIT OR Apache-2.0 |
| `gif` | 0.14.2 | MIT OR Apache-2.0 |
| `gl_generator` | 0.14.0 | Apache-2.0 |
| `glifo` | 0.5.0 | Apache-2.0 OR MIT |
| `glow` | 0.17.0 | MIT OR Apache-2.0 OR Zlib |
| `glutin` | 0.32.3 | Apache-2.0 |
| `glutin_egl_sys` | 0.7.1 | Apache-2.0 |
| `glutin_wgl_sys` | 0.6.1 | Apache-2.0 |
| `glutin-winit` | 0.5.0 | MIT |
| `granit-parser` | 3.1.0 | MIT OR Apache-2.0 |
| `guillotiere` | 0.7.0 | MIT/Apache-2.0 |
| `half` | 2.7.1 | MIT OR Apache-2.0 |
| `harfrust` | 0.15.0 | MIT |
| `hashbrown` | 0.17.2 | MIT OR Apache-2.0 |
| `ident_case` | 1.0.1 | MIT/Apache-2.0 |
| `image` | 0.25.10 | MIT OR Apache-2.0 |
| `image-webp` | 0.2.5 | MIT OR Apache-2.0 |
| `imgref` | 1.12.3 | CC0-1.0 OR Apache-2.0 |
| `itertools` | 0.14.0 | MIT OR Apache-2.0 |
| `itertools` | 0.15.0 | MIT OR Apache-2.0 |
| `itoa` | 1.0.19 | MIT OR Apache-2.0 |
| `khronos_api` | 3.1.0 | Apache-2.0 |
| `kurbo` | 0.13.1 | Apache-2.0 OR MIT |
| `lebe` | 0.5.3 | BSD-3-Clause |
| `libc` | 0.2.191 | MIT OR Apache-2.0 |
| `libloading` | 0.8.9 | ISC |
| `libloading` | 0.9.1 | ISC |
| `linebender_resource_handle` | 0.1.1 | Apache-2.0 OR MIT |
| `litrs` | 1.1.0 | MIT OR Apache-2.0 |
| `lock_api` | 0.4.14 | MIT OR Apache-2.0 |
| `log` | 0.4.35 | MIT OR Apache-2.0 |
| `loop9` | 0.1.5 | MIT |
| `macro_rules_attribute` | 0.2.3 | Apache-2.0 OR MIT OR Zlib |
| `macro_rules_attribute-proc_macro` | 0.2.3 | Apache-2.0 OR MIT OR Zlib |
| `matrixmultiply` | 0.3.11 | MIT/Apache-2.0 |
| `maybe-rayon` | 0.1.1 | MIT |
| `memchr` | 2.8.4 | Unlicense OR MIT |
| `minimal-lexical` | 0.2.1 | MIT/Apache-2.0 |
| `miniz_oxide` | 0.8.9 | MIT OR Zlib OR Apache-2.0 |
| `miniz_oxide` | 0.9.1 | MIT OR Zlib OR Apache-2.0 |
| `monostate` | 0.1.18 | MIT OR Apache-2.0 |
| `monostate-impl` | 0.1.18 | MIT OR Apache-2.0 |
| `moxcms` | 0.8.2 | BSD-3-Clause OR Apache-2.0 |
| `multiversion` | 0.8.1 | MIT OR Apache-2.0 |
| `multiversion` | 0.9.2 | MIT OR Apache-2.0 |
| `multiversion_no_op` | 1.0.0 | Apache-2.0 OR MIT |
| `multiversion-macros` | 0.8.1 | MIT OR Apache-2.0 |
| `multiversion-macros` | 0.9.2 | MIT OR Apache-2.0 |
| `ndarray` | 0.17.2 | MIT OR Apache-2.0 |
| `new_debug_unreachable` | 1.0.6 | MIT |
| `no_std_io2` | 0.9.4 | Apache-2.0 OR MIT |
| `nohash-hasher` | 0.2.0 | Apache-2.0 OR MIT |
| `nom` | 7.1.3 | MIT |
| `nom` | 8.0.0 | MIT |
| `noop_proc_macro` | 0.3.0 | MIT |
| `num-bigint` | 0.4.8 | MIT OR Apache-2.0 |
| `num-complex` | 0.4.6 | MIT OR Apache-2.0 |
| `num-derive` | 0.4.2 | MIT OR Apache-2.0 |
| `num-integer` | 0.1.47 | MIT OR Apache-2.0 |
| `num-rational` | 0.4.2 | MIT OR Apache-2.0 |
| `num-traits` | 0.2.19 | MIT OR Apache-2.0 |
| `oar-ocr` | 0.12.0 | Apache-2.0 |
| `oar-ocr-core` | 0.12.0 | Apache-2.0 |
| `once_cell` | 1.21.4 | MIT OR Apache-2.0 |
| `ort` | 2.0.0-rc.15 | MIT OR Apache-2.0 |
| `ort-sys` | 2.0.0-rc.15 | MIT OR Apache-2.0 |
| `owned_ttf_parser` | 0.25.3 | Apache-2.0 |
| `parking_lot` | 0.12.5 | MIT OR Apache-2.0 |
| `parking_lot_core` | 0.9.12 | MIT OR Apache-2.0 |
| `paste` | 1.0.15 | MIT OR Apache-2.0 |
| `pastey` | 0.1.1 | MIT OR Apache-2.0 |
| `pastey` | 0.2.3 | MIT OR Apache-2.0 |
| `peniko` | 0.6.1 | Apache-2.0 OR MIT |
| `pin-project-lite` | 0.2.19 | Apache-2.0 OR MIT |
| `png` | 0.18.1 | MIT OR Apache-2.0 |
| `polycool` | 0.4.0 | MIT OR Apache-2.0 |
| `ppv-lite86` | 0.2.21 | MIT OR Apache-2.0 |
| `proc-macro2` | 1.0.107 | MIT OR Apache-2.0 |
| `profiling` | 1.0.18 | MIT OR Apache-2.0 |
| `profiling-procmacros` | 1.0.18 | MIT OR Apache-2.0 |
| `pxfm` | 0.2.2 | BSD-3-Clause OR Apache-2.0 |
| `quick-error` | 2.0.1 | MIT/Apache-2.0 |
| `quote` | 1.0.47 | MIT OR Apache-2.0 |
| `rand` | 0.9.5 | MIT OR Apache-2.0 |
| `rand_chacha` | 0.9.0 | MIT OR Apache-2.0 |
| `rand_core` | 0.9.5 | MIT OR Apache-2.0 |
| `rav1e` | 0.8.1 | BSD-2-Clause |
| `ravif` | 0.13.0 | BSD-3-Clause |
| `rawpointer` | 0.2.1 | MIT/Apache-2.0 |
| `raw-window-handle` | 0.6.2 | MIT OR Apache-2.0 OR Zlib |
| `rayon` | 1.12.0 | MIT OR Apache-2.0 |
| `rayon-cond` | 0.4.0 | Apache-2.0/MIT |
| `rayon-core` | 1.13.0 | MIT OR Apache-2.0 |
| `read-fonts` | 0.46.0 | MIT OR Apache-2.0 |
| `regex` | 1.13.2 | MIT OR Apache-2.0 |
| `regex-automata` | 0.4.19 | MIT OR Apache-2.0 |
| `regex-syntax` | 0.8.12 | MIT OR Apache-2.0 |
| `rfd` | 0.18.0 | MIT |
| `rgb` | 0.8.53 | MIT |
| `rustversion` | 1.0.23 | MIT OR Apache-2.0 |
| `ryu` | 1.0.23 | Apache-2.0 OR BSL-1.0 |
| `scopeguard` | 1.2.0 | MIT OR Apache-2.0 |
| `self_cell` | 1.3.0 | Apache-2.0 OR GPL-2.0-only |
| `serde` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_core` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_derive` | 1.0.230 | MIT OR Apache-2.0 |
| `serde_json` | 1.0.157 | MIT OR Apache-2.0 |
| `serde-saphyr` | 3.1.0 | MIT OR Apache-2.0 |
| `sha2` | 0.10.9 | MIT OR Apache-2.0 |
| `simd_helpers` | 0.1.1 | MIT |
| `simd-adler32` | 0.3.10 | MIT |
| `simdutf8` | 0.1.5 | MIT OR Apache-2.0 |
| `skrifa` | 0.49.0 | MIT OR Apache-2.0 |
| `smallvec` | 1.16.6 | MIT OR Apache-2.0 |
| `smol_str` | 0.2.2 | MIT OR Apache-2.0 |
| `spm_precompiled` | 0.1.4 | Apache-2.0 |
| `stable_deref_trait` | 1.2.1 | MIT OR Apache-2.0 |
| `static_assertions` | 1.1.0 | MIT OR Apache-2.0 |
| `strsim` | 0.11.1 | MIT |
| `syn` | 2.0.119 | MIT OR Apache-2.0 |
| `syn` | 3.0.10 | MIT OR Apache-2.0 |
| `synstructure` | 0.14.0 | MIT |
| `target-features` | 0.1.6 | MIT OR Apache-2.0 |
| `thiserror` | 2.0.21 | MIT OR Apache-2.0 |
| `thiserror-impl` | 2.0.21 | MIT OR Apache-2.0 |
| `tiff` | 0.11.3 | MIT |
| `tinyvec` | 1.13.3 | Zlib OR Apache-2.0 OR MIT |
| `tokenizers` | 0.23.2 | Apache-2.0 |
| `tracing` | 0.1.45 | MIT |
| `tracing-attributes` | 0.1.32 | MIT |
| `tracing-core` | 0.1.37 | MIT |
| `ttf-parser` | 0.25.1 | MIT OR Apache-2.0 |
| `typenum` | 1.20.1 | MIT OR Apache-2.0 |
| `unicode_categories` | 0.1.1 | MIT OR Apache-2.0 |
| `unicode-bidi` | 0.3.18 | MIT OR Apache-2.0 |
| `unicode-general-category` | 1.1.0 | Apache-2.0 |
| `unicode-ident` | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| `unicode-normalization` | 0.1.26 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| `unicode-normalization-alignments` | 0.1.12 | MIT/Apache-2.0 |
| `unicode-properties` | 0.1.5 | (MIT OR Apache-2.0) AND Unicode-3.0 |
| `unicode-segmentation` | 1.14.0 | MIT OR Apache-2.0 |
| `unicode-width` | 0.2.3 | MIT OR Apache-2.0 |
| `uuid` | 1.29.3 | Apache-2.0 OR MIT |
| `v_frame` | 0.3.9 | BSD-2-Clause |
| `vello_common` | 0.4.0 | Apache-2.0 OR MIT |
| `vello_cpu` | 0.4.0 | Apache-2.0 OR MIT |
| `version_check` | 0.9.5 | MIT/Apache-2.0 |
| `wasm-bindgen` | 0.2.130 | MIT OR Apache-2.0 |
| `wasm-bindgen-macro` | 0.2.130 | MIT OR Apache-2.0 |
| `wasm-bindgen-macro-support` | 0.2.130 | MIT OR Apache-2.0 |
| `wasm-bindgen-shared` | 0.2.130 | MIT OR Apache-2.0 |
| `web-time` | 1.1.0 | MIT OR Apache-2.0 |
| `weezl` | 0.1.12 | MIT OR Apache-2.0 |
| `wide` | 1.8.0 | Zlib OR Apache-2.0 OR MIT |
| `windows` | 0.62.2 | MIT OR Apache-2.0 |
| `windows_x86_64_msvc` | 0.52.6 | MIT OR Apache-2.0 |
| `windows-collections` | 0.3.2 | MIT OR Apache-2.0 |
| `windows-core` | 0.62.2 | MIT OR Apache-2.0 |
| `windows-future` | 0.3.2 | MIT OR Apache-2.0 |
| `windows-implement` | 0.60.2 | MIT OR Apache-2.0 |
| `windows-interface` | 0.59.3 | MIT OR Apache-2.0 |
| `windows-link` | 0.2.1 | MIT OR Apache-2.0 |
| `windows-numerics` | 0.3.1 | MIT OR Apache-2.0 |
| `windows-result` | 0.4.1 | MIT OR Apache-2.0 |
| `windows-strings` | 0.5.1 | MIT OR Apache-2.0 |
| `windows-sys` | 0.52.0 | MIT OR Apache-2.0 |
| `windows-sys` | 0.61.2 | MIT OR Apache-2.0 |
| `windows-targets` | 0.52.6 | MIT OR Apache-2.0 |
| `windows-threading` | 0.2.1 | MIT OR Apache-2.0 |
| `winit` | 0.30.13 | Apache-2.0 |
| `xml-rs` | 0.8.29 | MIT |
| `y4m` | 0.8.0 | MIT |
| `yoke` | 0.8.4 | Unicode-3.0 |
| `yoke-derive` | 0.8.4 | Unicode-3.0 |
| `zerocopy` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| `zerocopy-derive` | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT |
| `zerofrom` | 0.1.8 | Unicode-3.0 |
| `zerofrom-derive` | 0.1.8 | Unicode-3.0 |
| `zlib-rs` | 0.6.10 | Zlib |
| `zmij` | 1.0.23 | MIT |
| `zune-core` | 0.5.5 | MIT OR Apache-2.0 OR Zlib |
| `zune-inflate` | 0.2.55 | MIT OR Apache-2.0 OR Zlib |
| `zune-jpeg` | 0.5.17 | MIT OR Apache-2.0 OR Zlib |
