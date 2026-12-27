# ADR-0001: Framework UI

- Status: **Accepted**
- Tanggal: 2026-12-27
- Keputusan: **iced 0.14 dengan renderer CPU `tiny-skia` sebagai default**. gpui ditolak.

## Konteks

Verdigris butuh UI lintas platform (Linux X11/Wayland, Windows, macOS) dengan target startup <150 ms, RAM idle <80 MB, CPU idle ~0%, latensi ketik <16 ms, dan **tidak membebani GPU**. UI hanya bergantung pada `verdigris-application`, sehingga framework bisa diganti tanpa menyentuh domain.

Kandidat awal: gpui 0.3.0 (framework Zed), iced 0.14.0, egui 0.38.1. egui dicoret di awal karena lemah untuk editor kode besar dan layout kompleks. gpui dan iced masing-masing dibuat spike dengan fitur identik: satu file, baris tervirtualisasi, multi-cursor, seleksi, ketik, undo/redo, simpan, status bar, semua edit lewat `verdigris_application::execute`. Keduanya diukur dengan `scripts/measure_ui.py` dan mode `--bench-scroll` / `--bench-type` (satu baris di-scroll atau satu karakter diketik per frame, layar penuh).

## Hasil

### Linux lokal (i7-13650HX, Intel UHD + NVIDIA RTX 4060, Wayland, 1080p @ 115%)

| | gpui | iced + tiny-skia |
|---|---|---|
| Frame pertama, GPU NVIDIA sedang tidur | 2.030–2.473 ms | **54–63 ms** |
| Frame pertama, GPU NVIDIA sudah aktif | 135–153 ms | 54–63 ms |
| RSS idle (file 10k baris) | 148–150 MiB | **27 MiB** |
| CPU idle | 0% | 0% |
| Driver GPU yang dimuat | Vulkan Intel + NVIDIA, EGL Mesa + NVIDIA, LLVM | **tidak ada**; GPU NVIDIA tetap tidur |
| Binary release | 11,5 MB | 6,7 MB |
| Dependensi crate UI | 577 | 211 |

iced, layar penuh 1080p (XWayland): scroll 18,6 ms/frame, ketik 1,2 ms/frame. Benchmark frame gpui tidak bisa diukur lokal (backend X11 gpui tidak menghasilkan frame di XWayland, dan Wayland menghentikan frame callback saat layar idle), jadi perbandingan frame diambil dari CI.

### Runner CI (tanpa GPU fisik; macOS merender 2×)

| | gpui | iced + tiny-skia |
|---|---|---|
| Windows: frame pertama / RSS | 58–65 ms / 41–45 MiB | 64–73 ms / **25 MiB** |
| Windows: scroll / ketik per frame | 17,4 / 16,4 ms | **12,4 / 1,3 ms** |
| Linux (Xvfb): frame pertama / RSS | 118–119 ms / 128 MiB | **41–46 ms / 18 MiB** |
| Linux (Xvfb): scroll / ketik per frame | 48,0 / 48,0 ms (lavapipe) | **7,7 / 0,8 ms** |
| macOS (VM): frame pertama / RSS | 463–685 ms / **62–66 MiB** | 649–656 ms / 92 MiB |
| macOS (VM): scroll / ketik per frame | **22,9 / 19,5 ms** | 27,0 / 15,8 ms |

## Keputusan

**iced 0.14, renderer `tiny-skia` (CPU) sebagai default.** Feature iced: `tiny-skia`, `crisp`, `thread-pool`, `x11`, `wayland` (tanpa `wgpu`).

Alasan:
1. **Tidak membebani GPU, secara harfiah.** Tidak ada driver GPU yang dimuat. gpui, dengan renderer wgpu-nya, membuat instance Vulkan + GL dan mengenumerasi semua adapter. Di laptop hybrid ini membangunkan GPU diskrit (startup ~2 s) dan memuat ~100 MiB pustaka driver. Ini perilaku internal gpui yang tidak bisa diubah tanpa fork.
2. **Startup dan memori** memenuhi target dengan selisih lebar di Linux dan Windows (27 MiB vs target 80 MiB).
3. **Latensi ketik** 0,8–1,6 ms/frame: tiny-skia hanya menggambar ulang area yang berubah.
4. **Risiko ekosistem lebih rendah**: iced punya rilis terjadwal dan dokumentasi. gpui pre-1.0 tanpa MSRV, dan spike menemukan jebakan yang tidak terdokumentasi: tanpa fitur `wayland`/`x11` Linux tidak membuka jendela, dan tanpa `font-kit` macOS tidak merender teks, keduanya tanpa error.

## Konsekuensi dan batasan

- **Scroll di resolusi tinggi.** Scroll menggambar ulang seluruh jendela oleh CPU: ~19 ms/frame di 1080p, dan naik sebanding jumlah piksel (perkiraan ~4× di 4K). Di macOS Retina (2×), iced juga lebih boros memori (92 vs 66 MiB) dan sedikit lebih lambat dari gpui.
  Mitigasi yang sudah diverifikasi di source iced 0.14:
  - aktifkan feature `wgpu` sebagai renderer **kedua**, dengan tipe renderer `fallback::Renderer<tiny_skia, wgpu>` sehingga tiny-skia selalu dicoba duluan;
  - wgpu hanya dipakai bila pengguna meminta (`ICED_BACKEND=wgpu`), dan `iced_wgpu` menolak nama backend lain **sebelum** membuat instance, jadi tanpa permintaan itu tidak ada driver yang dimuat;
  - tidak butuh `unsafe`.

  Dikerjakan saat ada pengukuran di layar 4K/Retina fisik.
- **Operasi scroll widget tidak memicu redraw** di iced 0.14 (`Action::Widget` di `iced_winit` tidak meminta redraw). Editor merantaikan pesan no-op setelah scroll (`redraw_after`).
- **IME belum ada**: input masih teks yang sudah di-commit; preedit CJK harus disambungkan ke input method iced sebelum Fase 2 selesai.
- **macOS belum diukur di mesin fisik.** Angka macOS di atas dari VM dengan GPU virtual.
- iced dikompilasi dengan MSRV-nya sendiri; `verdigris-ui` dikecualikan dari job MSRV 1.88 crate inti.

## Alternatif yang ditolak

- **gpui 0.3.0**: rendering GPU dan teks yang matang, tapi gagal di target utama Verdigris pada Linux hybrid (startup ~2 s, 150 MiB, membangunkan GPU diskrit), API pre-1.0 yang sering berubah, dan tanpa MSRV. Kode spike-nya dihapus; hasil di atas tetap jadi rujukan.
- **egui**: immediate mode cocok untuk panel tool, lemah untuk editor kode besar dan layout ala VS Code.
