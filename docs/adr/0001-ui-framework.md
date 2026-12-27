# ADR-0001: Framework UI

- Status: **Proposed** (difinalkan setelah spike pengukuran di Fase 2)
- Tanggal: 2026-12-27

## Konteks

Oxide butuh UI lintas platform (Linux X11/Wayland, Windows, macOS) dengan target startup <150 ms, RAM idle <80 MB, CPU idle ~0%, dan rendering teks kode berkualitas (shaping, font fallback, ligature, IME). UI hanya bergantung pada `oxide-application`, sehingga framework bisa diganti tanpa menyentuh domain.

Versi yang dicek di crates.io (`cargo info`, 2026-12-27): `gpui 0.3.0` (Apache-2.0; backend platform dipilih lewat crate terpisah `gpui_platform 0.3.0`; README-nya menyatakan tanpa jaminan MSRV dan selalu mengikuti Rust stable terbaru), `iced 0.14.0` (MIT; default renderer `wgpu` + fallback `tiny-skia`), `egui 0.38.1`.

## Perbandingan

| | gpui | iced | egui (+eframe/wgpu) |
|---|---|---|---|
| Model | Hybrid retained/immediate, dibuat untuk editor (Zed) | Retained, arsitektur Elm | Immediate mode |
| Rendering | API grafis per OS (menurut README 0.3.0): Metal (macOS), DirectX 11 (Windows), wgpu (Linux) | wgpu, atau **tiny-skia (CPU)** sebagai fallback | wgpu / glow |
| Teks editor kode | Terbukti di Zed: shaping, fallback, ribuan baris dengan virtualisasi | cosmic-text; widget `text_editor` ada, tapi belum terbukti untuk editor kode besar | Cukup untuk panel, lemah untuk editor kode besar |
| Idle CPU | Redraw berbasis event | Redraw berbasis event | Repaint saat input; mudah tidak sengaja jadi loop kontinu |
| Kematangan API | Pre-1.0, API sering berubah, dokumentasi tipis | Pre-1.0, rilis lebih terjadwal, dokumentasi lebih baik | Stabil dan dokumentasi bagus |
| Ekosistem komponen | `gpui-component` (pihak ketiga) | Widget bawaan + pihak ketiga | Sangat luas |
| Risiko | Bergantung arah upstream Zed | Performa editor besar harus dibangun sendiri | Layout kompleks ala VS Code lebih sulit |

## Keputusan (sementara)

**gpui** sebagai kandidat utama untuk `oxide-ui`, dengan **iced** sebagai fallback.

Alasan: Oxide adalah editor kode, dan bagian tersulit (rendering teks cepat, virtualisasi, input/IME lintas OS) sudah dipecahkan dan dipakai produksi oleh gpui. Di macOS dan Windows ia memakai API grafis native (Metal/DX11); di Linux memakai wgpu. Iced menjadi fallback karena renderer CPU `tiny-skia` memberi jalur "tanpa membebani GPU" serta API dan dokumentasi yang lebih stabil.

## Gerbang spike (Fase 2) sebelum status → Accepted

Bangun "hello editor" (satu file 10k baris, scroll, ketik) di gpui, dan bila perlu di iced. Ukur di build `--release` pada ketiga OS:
- waktu ke frame pertama,
- RSS idle 30 detik setelah dibuka,
- CPU idle,
- latensi ketik.

Inisialisasi driver GPU sendiri bisa memakan puluhan MB. Bila target 80 MB tidak tercapai oleh framework mana pun, target direvisi di ADR ini berdasarkan angka ukur, bukan diasumsikan.

## Hasil spike (Fase 2)

Spike: `crates/oxide-ui` (binary `oxide`): satu file, baris tervirtualisasi (`uniform_list`), multi-cursor, ketik, undo/redo, simpan, semuanya lewat `oxide_application`. Diukur dengan `scripts/measure_ui.py` (build release, file 10k baris, idle 10–15 s).

### Linux lokal (i7-13650HX, Intel UHD + NVIDIA RTX 4060, Wayland)

| Konfigurasi driver | Frame pertama | RSS idle | CPU idle |
|---|---|---|---|
| Default (Intel + NVIDIA terpasang) | 135–153 ms | 148–150 MiB | 0,00% |
| Hanya driver Intel (`VK_DRIVER_FILES`, `__EGL_VENDOR_LIBRARY_FILENAMES`) | 121–168 ms | 79 MiB | 0,00% |

- **GPU diskrit dibangunkan saat start.** Enumerasi semua adapter membuka GPU NVIDIA walau yang dipakai GPU Intel. Saat GPU NVIDIA sedang tidur (runtime PM `suspended`), frame pertama **2.030 ms**; saat sudah aktif, 155 ms. Di laptop hybrid, membuka editor dari kondisi dingin praktis selalu memakan ~2 s dan menyalakan GPU diskrit. Ini melanggar target "startup <150 ms tanpa membebani GPU". Dengan hanya driver Intel yang terlihat, masalah ini tidak muncul.
- Run pertama setelah build atau ganti driver: 2–4 s (cache shader/pipeline driver dingin, plus efek di atas).
- Memori anonim milik proses hanya ~30 MiB. Sisanya pustaka driver yang di-map dari disk: driver NVIDIA ~62 MiB, LLVM (Mesa) 25 MiB, Mesa gallium 9 MiB.
- Penyebab: renderer wgpu di gpui membuat instance dengan backend Vulkan **dan** GL lalu mengenumerasi semua adapter, sehingga semua driver Vulkan dan semua vendor EGL dimuat. Tidak bisa diubah tanpa fork gpui. Laptop hybrid adalah kasus terburuk; di mesin satu GPU target 80 MiB tercapai tipis.
- Binary release 11,5 MB; crate UI menarik 577 dependensi.

### Jebakan yang ditemukan (tidak terdokumentasi di README gpui 0.3.0)

- Fitur `wayland`/`x11` di `gpui_platform` bukan default. Tanpanya Linux tidak membuka jendela sama sekali, tanpa error.
- Fitur `font-kit` bukan default. Tanpanya macOS tidak merender teks (hanya `log::warn`, tidak terlihat tanpa logger).
- Text system Linux (cosmic-text) mencocokkan nama family persis; tidak ada alias `monospace`. Spike memilih font monospace pertama yang terpasang.
- gpui tidak menjanjikan MSRV, jadi `oxide-ui` dikecualikan dari job MSRV 1.88 (crate inti tetap 1.88).

### Runner CI (workflow `ui-metrics`, 2026-12-27)

Runner tidak punya GPU fisik: Linux memakai lavapipe (Vulkan software) di bawah Xvfb, Windows adapter D3D11 software, macOS GPU tervirtualisasi. Angka ini untuk perbandingan, bukan angka mesin pengguna. Idle 15 s, file 10k baris, 3 run.

| OS | Frame pertama | RSS idle | USS | CPU idle |
|---|---|---|---|---|
| Linux (lavapipe) | 3.789 ms dingin, lalu 96–97 ms | 128–140 MiB | 123–135 MiB | 0,0–0,1% |
| Windows (D3D11 software) | 72–90 ms | 41–45 MiB | 15–16 MiB | 0,3–0,9% |
| macOS arm64 (GPU virtual) | 1.008 ms dingin, lalu 362–435 ms | 62–67 MiB | n/a | 0% |

USS tidak diukur di macOS: `task_for_pid` dari proses non-root bisa memunculkan dialog otorisasi Developer Tools dan menggantung runner (terjadi di dua run pertama).

### Penilaian gerbang

| Target | Windows | macOS | Linux satu GPU | Linux hybrid NVIDIA |
|---|---|---|---|---|
| Frame pertama < 150 ms | ✅ | ❓ (VM 362–435 ms, perlu Mac fisik) | ✅ (121–168 ms) | ❌ (~2 s saat GPU diskrit tidur) |
| RAM idle < 80 MB | ✅ (41–45 MiB) | ✅ (62–67 MiB) | ✅ tipis (79 MiB) | ❌ (150 MiB) |
| CPU idle ~0% | ✅ | ✅ | ✅ | ✅ |

Gerbang **belum lulus** untuk Linux di laptop hybrid, dan macOS belum diukur di mesin fisik. Penyebab di Linux ada di gpui sendiri (enumerasi semua adapter dengan backend Vulkan + GL), bukan di kode Oxide.

### Langkah berikutnya

1. Spike pembanding **iced 0.14 dengan renderer `tiny-skia` (CPU)** dengan fitur dan skrip ukur yang sama. Renderer CPU tidak menyentuh driver GPU sama sekali, jadi justru menjawab dua kegagalan di atas; pertanyaannya apakah rendering teks dan scroll tetap lancar.
2. Laporkan perilaku enumerasi adapter ke upstream gpui (memilih GPU compositor sebelum membuka semua driver).
3. Ukur di Mac fisik.

Keputusan final diambil setelah langkah 1.

## Konsekuensi

- gpui menarik banyak dependensi transitif (taffy, resvg, image, accesskit, icu_segmenter); dampaknya ke ukuran binary dan startup diukur di spike.
- README gpui menyarankan `[patch.crates-io]` untuk beberapa bug di dependensi transitif (calloop, khronos-egl di Linux); evaluasi saat spike.
- Versi gpui di-pin eksak di `[workspace.dependencies]`, dan setiap upgrade diperlakukan sebagai perubahan berisiko yang butuh review khusus.
- Semua logika tetap di application/domain agar biaya migrasi ke iced terbatas pada `oxide-ui`.
