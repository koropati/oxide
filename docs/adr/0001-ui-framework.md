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

- Run pertama setelah build atau ganti driver: 2–4 s (cache shader/pipeline driver dingin); berikutnya ~150 ms.
- Memori anonim milik proses hanya ~30 MiB. Sisanya pustaka driver yang di-map dari disk: driver NVIDIA ~62 MiB, LLVM (Mesa) 25 MiB, Mesa gallium 9 MiB.
- Penyebab: renderer wgpu di gpui membuat instance dengan backend Vulkan **dan** GL lalu mengenumerasi semua adapter, sehingga semua driver Vulkan dan semua vendor EGL dimuat. Tidak bisa diubah tanpa fork gpui. Laptop hybrid adalah kasus terburuk; di mesin satu GPU target 80 MiB tercapai tipis.
- Binary release 11,5 MB; crate UI menarik 577 dependensi.

### Jebakan yang ditemukan (tidak terdokumentasi di README gpui 0.3.0)

- Fitur `wayland`/`x11` di `gpui_platform` bukan default. Tanpanya Linux tidak membuka jendela sama sekali, tanpa error.
- Fitur `font-kit` bukan default. Tanpanya macOS tidak merender teks (hanya `log::warn`, tidak terlihat tanpa logger).
- Text system Linux (cosmic-text) mencocokkan nama family persis; tidak ada alias `monospace`. Spike memilih font monospace pertama yang terpasang.
- gpui tidak menjanjikan MSRV, jadi `oxide-ui` dikecualikan dari job MSRV 1.88 (crate inti tetap 1.88).

### macOS dan Windows

Diukur oleh workflow `ui-metrics` di runner CI (tanpa GPU fisik: Windows memakai adapter D3D11 software, macOS GPU tervirtualisasi, Linux lavapipe). Hasil dicatat di sini setelah run pertama.

## Konsekuensi

- gpui menarik banyak dependensi transitif (taffy, resvg, image, accesskit, icu_segmenter); dampaknya ke ukuran binary dan startup diukur di spike.
- README gpui menyarankan `[patch.crates-io]` untuk beberapa bug di dependensi transitif (calloop, khronos-egl di Linux); evaluasi saat spike.
- Versi gpui di-pin eksak di `[workspace.dependencies]`, dan setiap upgrade diperlakukan sebagai perubahan berisiko yang butuh review khusus.
- Semua logika tetap di application/domain agar biaya migrasi ke iced terbatas pada `oxide-ui`.
