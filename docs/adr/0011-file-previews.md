# ADR-0011: Preview file (Markdown, gambar, SVG, HTML, biner)

- Status: **Accepted**
- Tanggal: 2026-12-29

## Konteks

User ingin melihat format Markdown seperti preview di VS Code, dan juga preview HTML serta file lain. Sebelumnya gambar dan file biner gagal dibuka dengan error "not valid UTF-8".

## Keputusan

- **Markdown:** memakai widget `markdown` iced 0.14 (pulldown-cmark), yang mendukung heading, list, task list, tabel, quote, garis, strikethrough, inline code, blok kode, link, dan gambar.
  - **Open Preview** (Ctrl+Shift+V): preview menggantikan teks. Edit ditolak di `run()`, satu-satunya pintu semua perintah edit, jadi teks yang tidak terlihat tidak bisa berubah.
  - **Open Preview to the Side:** editor dan preview berdampingan 50/50, dan preview diperbarui saat mengetik. Hasil parse di-cache per (path, versi dokumen, tema gelap/terang).
  - Menjalankan perintah yang sama sekali lagi menutup preview, seperti VS Code. Tombolnya ada di ujung kanan tab bar, dengan tooltip.
  - HTML mentah di Markdown, yang lazim di README, diubah dulu menjadi Markdown:
    - `<img>` menjadi gambar;
    - `<picture>` memilih `<source media=dark>` pada tema gelap;
    - `<a>`, `<strong>`/`<b>`, `<em>`/`<i>`, `<code>`, dan `<br>` ikut diubah;
    - tag lain dibuang;
    - blok kode tidak disentuh.
  - Gambar lokal tampil (raster lewat `image`, SVG lewat `svg`).
- **Link di preview:**
  - `http`, `https`, dan `mailto` dibuka dengan aplikasi sistem;
  - path relatif dibuka di editor;
  - anchor dan skema lain (`file:`, `javascript:`, `data:`, `vscode:`) tidak diikuti.
- **Gambar** (png, jpg, gif, webp, bmp, ico): tab viewer (`Workspace::open_viewer`, `Tab::is_viewer`). Gambar ditampilkan diperkecil agar muat. Save dan Save As tidak pernah menulis ke file yang ditampilkan.
- **SVG:** dibuka sebagai teks seperti di VS Code, dengan preview hasil render dari teks yang sedang diedit.
- **HTML:** VS Code sendiri tidak punya preview HTML bawaan; ekstensi Live Preview memakai browser. Jadi tombol dan perintah **Open in Browser** membuka file di browser default. Iced tidak punya web engine, dan menyematkan WebKit/WebView2 bertentangan dengan target RAM dan startup.
- **File biner** (pdf, office, arsip, media, executable, dan file apa pun yang gagal di-decode sebagai teks): tab viewer dengan tombol **Open with System App**.
- **Pembuka aplikasi sistem:** `xdg-open` (Linux/BSD), `open` (macOS), `rundll32 url.dll,FileProtocolHandler` (Windows). Selalu tanpa shell.

## Dependensi

- Fitur iced `markdown` (pulldown-cmark 0.12) dan `image-without-codecs`.
- `image` 0.25 dengan hanya codec png, jpeg, gif, webp, bmp, dan ico; tanpa `rayon` dan tanpa format lain.
- Semuanya Rust murni.

## Batasan

- Blok kode di preview belum diwarnai; highlighter iced berbasis syntect yang berat. Jalur upgrade: memakai tree-sitter yang sudah ada.
- Gambar remote di Markdown tampil sebagai teks alt.
- Anchor `#bagian` belum menggulir.
- Layout HTML (alignment, lebar, tabel berisi gambar) tidak dipertahankan.
- Belum ada informasi ukuran gambar di status bar, zoom, maupun preview PDF di dalam aplikasi.
