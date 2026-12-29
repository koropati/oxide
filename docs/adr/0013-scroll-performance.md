# ADR-0013: Performa scroll (state baris dan iced_tiny_skia yang di-patch)

- Status: **Accepted**
- Tanggal: 2026-12-30

## Konteks

Scroll di editor butuh sekitar 34–65 ms per frame. Angkanya bervariasi menurut kondisi mesin, dan dalam jendela normal bisa ~40% lebih lambat daripada fullscreen. Target CLAUDE.md adalah di bawah 16 ms.

`perf` tidak tersedia, dan `ptrace_scope=1` melarang menempel ke proses lain. Karena itu profil diambil dengan `eu-stack`: proses benchmark mengizinkan dirinya ditelusuri lewat `prctl(PR_SET_PTRACER, ANY)` sebelum `exec`, lalu stack-nya di-sample setiap ~50 ms. Hasilnya menunjukkan empat penyebab:

1. **Shaping ulang semua baris setiap frame (~25%).** `keyed_column` iced 0.14 hanya mencocokkan key bila ada anak yang disisipkan atau dihapus (`diff_children_custom_with_search`). Scroll mempertahankan jumlah baris yang terlihat, sehingga state dipasangkan berdasarkan posisi: setiap baris menerima state tetangganya dan di-shape ulang.
2. **Clip mask dihapus utuh (~45%).** Damage satu frame scroll pecah menjadi ~80–90 wilayah, karena iced mengurutkan persegi damage berdasarkan jarak ke titik (0,0), lalu kolom nomor baris dan teks yang lebarnya berbeda-beda tidak tergabung. Untuk setiap wilayah × layer, `adjust_clip_mask` menghapus mask seukuran jendela (`memset` ~2 MB), lalu mengisinya lagi.
3. **Glyph kosong tidak di-cache.** Spasi, termasuk indentasi, dirasterisasi ulang setiap frame, dengan font hinting.
4. **Quad dan border yang sebagian terpotong** (latar sidebar, panel, border tab, garis baris aktif) dirasterisasi utuh lewat mask, sekali untuk setiap wilayah yang disentuhnya. Offset 4 px dari strip resize (ADR jendela kustom) membuat lebih banyak quad jatuh ke jalur ini.

## Keputusan

- **Widget `lines`** (`crates/verdigris-ui/src/lines.rs`) menggantikan `keyed_column` untuk baris editor. `diff` mengambil state lama berdasarkan key (nomor baris), sehingga scroll hanya men-shape baris yang baru terlihat.
- **`iced_tiny_skia` 0.14.1 di-vendor** di `vendor/iced_tiny_skia` lewat `[patch.crates-io]`. Isinya salinan rilis crates.io (MIT, lisensi iced disertakan) dengan tiga patch yang ditandai `Verdigris patch`:
  1. `GlyphCache::allocate` mengingat glyph tanpa piksel, jadi tidak dirasterisasi lagi.
  2. `adjust_clip_mask` hanya menghapus kotak yang terakhir diisinya, bukan seluruh mask. Mask lain, misalnya setelah ukuran jendela berubah, tetap dihapus seluruhnya. Hanya fungsi ini yang menulis ke clip mask, dan mask baru selalu nol, jadi semua piksel non-nol selalu berada di dalam kotak terakhir.
  3. `draw_quad` mengisi quad persegi berwarna polos, dan menggambar border persegi sebagai empat tepi, hanya pada bagian yang terlihat (`fill_rect` tanpa mask). Quad bersudut bulat, gradien, dan bayangan tetap memakai jalur lama.
- **Workspace mengecualikan `vendor/`**, sehingga lint dan format kita tidak diterapkan pada kode upstream.

## Alternatif yang ditolak

- **Menambahkan spasi tak terlihat di ujung setiap baris**, supaya semua persegi damage sama lebar dan bergabung menjadi satu wilayah. Jumlah wilayah memang turun dari ~85 menjadi 1. Tetapi spasi tidak di-cache (penyebab 3), shaping per baris menjadi lebih mahal, dan hasil akhirnya lebih lambat daripada patch di atas.
- **Pindah ke renderer wgpu:** ditolak oleh ADR-0001.

## Hasil

Diukur berselang-seling di mesin yang sama (`--bench-scroll 300` dan `--bench-type 300` pada `main.rs`):

| | Sebelum | Sesudah |
|---|---|---|
| Scroll (ms/frame) | 34.1–34.3 | 5.8–5.9 |
| Ketik (ms/frame) | 4.5–4.7 | 3.8–3.9 |
| Scroll dengan strip resize 4 px | ~1.4× lebih lambat dari fullscreen | sama dengan fullscreen |

Frame pertama tidak berubah; RAM idle naik ~1.5 MB.

## Batasan

- **Patch harus dibawa saat upgrade iced.** Bandingkan `vendor/iced_tiny_skia` dengan rilis baru, terapkan lagi tiga patch (cari `Verdigris patch`), atau hapus vendor bila upstream sudah memperbaikinya. Patch ini layak dikirim ke upstream.
- **Damage masih pecah menjadi ~80 wilayah per frame.** Kini setiap wilayah murah, tetapi teks di dalamnya masih digambar ulang per wilayah.
