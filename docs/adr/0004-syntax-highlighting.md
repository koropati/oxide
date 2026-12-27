# ADR-0004: Syntax highlighting dengan tree-sitter

- Status: **Accepted**
- Tanggal: 2026-12-27

## Konteks

Editor butuh pewarnaan sintaks dengan warna tema VS Code. Pilihannya TextMate grammar (regex, seperti VS Code) atau tree-sitter (parser sungguhan, dipakai Neovim, Zed, Helix). Target performa: ketik < 16 ms per frame, startup < 150 ms.

## Keputusan

- **tree-sitter 0.26.13** dan **tree-sitter-highlight 0.26.13**, versi terbaru yang bisa di-build dengan MSRV 1.88 (0.27 butuh Rust lebih baru).
- Grammar awal: Rust, TOML, JSON, Python, JavaScript/JSX, TypeScript, TSX, Bash. Query TypeScript digabung dengan query JavaScript karena hanya berisi tambahan. Markdown ditunda (butuh dua grammar plus injection).
- Arsitektur: port `SyntaxHighlighter` di `verdigris-application` mengembalikan token dalam rentang byte untuk sebuah teks. `highlight_window` mengubahnya menjadi span per baris dalam kolom karakter. Adapter `verdigris-syntax` mengimplementasikan port dengan tree-sitter. UI hanya memanggil use case.
- Warna token diambil dari `tokenColors` dark_plus/dark_vs milik VS Code (diwarisi Dark Modern), dicocokkan ke scope TextMate terdekat.
- **Highlight per jendela**: hanya baris terlihat + 150 baris konteks di atas + 50 di bawah. Hasil di-cache per file dan dipakai ulang selama versi dokumen sama dan jendela masih mencakup layar.

## Pengukuran (Linux lokal, release, file Rust 10k baris, XWayland layar penuh)

| | Highlight seluruh file | Highlight per jendela |
|---|---|---|
| Ketik per frame | 153 ms (p95 610 ms) | 6,4 ms (p95 5,6 ms) |
| Frame pertama | 176–186 ms | 77–91 ms |
| RAM idle | 52 MiB | 34 MiB |

Dua perbaikan render ikut dibutuhkan: satu `rich_text` per baris (bukan satu widget per token) dan `keyed_column` per nomor baris (state widget ikut baris saat scroll). Binary naik dari 8,4 MB ke ~15 MB karena grammar.

## Konsekuensi

- Komentar blok atau string multi-baris yang dimulai lebih dari 150 baris di atas layar bisa salah warna.
- Setiap edit mem-parse ulang jendela (~250 baris). Upgrade: parsing inkremental tree-sitter atas seluruh file (pohon per dokumen, `InputEdit` dari diff), lalu query hanya pada rentang terlihat.
- Belum ada injection (bahasa tersemat) dan locals.
- Grammar menambah ~7 MB binary; bahasa baru ditambah bila manfaatnya jelas.

## Alternatif yang ditolak

- **TextMate grammar (syntect)**: kompatibel langsung dengan grammar VS Code, tapi berbasis regex per baris, lebih lambat untuk file besar dan kurang akurat untuk konstruksi bersarang. Tetap relevan untuk Fase 5 (grammar dari ekstensi VS Code).
- **Highlight seluruh file per ketikan**: diukur 153 ms per frame, gagal target.
