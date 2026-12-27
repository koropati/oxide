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

## Konsekuensi

- gpui menarik banyak dependensi transitif (taffy, resvg, image, accesskit, icu_segmenter); dampaknya ke ukuran binary dan startup diukur di spike.
- README gpui menyarankan `[patch.crates-io]` untuk beberapa bug di dependensi transitif (calloop, khronos-egl di Linux); evaluasi saat spike.
- Versi gpui di-pin eksak di `[workspace.dependencies]`, dan setiap upgrade diperlakukan sebagai perubahan berisiko yang butuh review khusus.
- Semua logika tetap di application/domain agar biaya migrasi ke iced terbatas pada `oxide-ui`.
