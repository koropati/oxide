# ADR-0006: Client LSP sendiri di atas stdio

- Status: **Accepted**
- Tanggal: 2026-12-28

## Konteks

Fase 3 butuh diagnostics, Go to Definition, lalu hover, completion, dan lainnya, dari language server yang sudah ada (rust-analyzer, pyright, typescript-language-server, dan sebagainya). Syaratnya:

- Server di-spawn **lazy**: tidak ada biaya sampai file yang dilayaninya dibuka.
- UI tidak boleh pernah menunggu server.
- Offset di domain dan application berupa indeks char. Konversi ke encoding protokol dilakukan di adapter.

## Keputusan

- **Port** `LanguageClient` beserta tipe `Diagnostic`, `Location`, `Severity`, dan `LanguageEvent` ada di `verdigris-application`, dengan posisi berupa `LineCol` (kolom char). Request tidak memblokir: request mengembalikan id, dan jawabannya datang sebagai event.
- **Adapter** `verdigris-lsp` hanya memakai `serde_json`. Framing `Content-Length`, URI `file://`, dan konversi posisi ditulis sendiri karena masing-masing hanya beberapa baris dan sudah dites. Tanpa `lsp-types` dan tanpa tokio.
- Tiga thread per server:
  - **Penulis**: mengirim `initialize`, menunggu jawabannya, mengirim `initialized`, lalu menguras antrean. Pesan yang dikirim UI sebelum server siap masuk antrean, jadi UI tidak pernah menunggu handshake.
  - **Pembaca**: mengubah pesan server menjadi `LanguageEvent`, dan menjawab request dari server dengan hasil kosong.
  - **stderr**: menyimpan 20 baris terakhir sebagai alasan kalau server mati.
- **Encoding posisi**: client menawarkan `utf-32` lalu `utf-16` (LSP 3.17 `positionEncodings`). Pada utf-32 kolom protokol sama dengan kolom char; rust-analyzer memilih ini. Server lain jatuh ke utf-16 dan kolomnya dikonversi per baris. Pemecahan baris mengikuti LSP (`\n`, `\r\n`, `\r`), sama dengan buffer.
- **Sinkronisasi**: teks penuh per versi dokumen (`didOpen`, `didChange`, `didClose`). `didSave` memicu pemeriksaan yang lebih lambat (rust-analyzer menjalankan `cargo check`).
- **UI**: `sync_language()` berjalan setelah setiap update, membandingkan versi dokumen tiap tab, dan memulai server saat pertama kali dibutuhkan. Event diteruskan lewat `Task::run` dari channel `futures`.
- **Pemilihan server** dari ekstensi file. Program dicari di PATH dan bisa ditimpa lewat `VERDIGRIS_LSP_RUST`, `VERDIGRIS_LSP_PYTHON`, `VERDIGRIS_LSP_TYPESCRIPT`, atau `VERDIGRIS_LSP_BASH`. Server yang gagal start atau mati tidak dicoba ulang sampai aplikasi dibuka lagi, dan alasannya ditulis ke Output.

## Pengukuran (Linux lokal, release, main.rs 2.493 baris, interleaved)

| | Sebelum | Sesudah, tanpa server | Sesudah, dengan rust-analyzer |
|---|---|---|---|
| Frame pertama | 92–108 ms | 106–115 ms | 117–126 ms |
| RAM idle (proses editor) | 35–36 MiB | 36 MiB | 36 MiB |
| Ketik per frame | 3,6–3,7 ms | 3,7 ms | 5,6 ms (p95 10 ms) |
| Scroll per frame | 33,2–33,6 ms | 33,1–33,5 ms | — |

Angka absolut sesi ini lebih tinggi dari ADR sebelumnya karena kondisi mesin; perbandingannya interleaved. Tambahan waktu ketik dengan rust-analyzer berasal dari penyalinan teks penuh per ketikan dan dari rust-analyzer yang memakai CPU di core yang sama. RAM rust-analyzer sendiri (ratusan MiB) ada di proses terpisah dan baru muncul saat file Rust dibuka.

## Tambahan: completion dan hover (2026-12-28)

- **Port**: `completion` dan `hover` mengembalikan id. Jawabannya berupa `LanguageEvent::Completion(id, Completions)` dan `Hover(id, Option<String>)`.
- **Item completion**: label, jenis (ikon), detail, teks sisipan, dan range pengganti dari server (`textEdit` atau `InsertReplaceEdit.insert`). Client tidak mengklaim dukungan snippet; snippet yang tetap dikirim server diubah jadi teks biasa (`${1:x}` → `x`).
- **ContentModified (-32801)**: rust-analyzer membatalkan request ketika state-nya berubah, termasuk saat project selesai dimuat. Adapter mengirim ulang request dengan id yang sama, maksimal 3 kali, sesuai anjuran spesifikasi.
- **Kapan completion diminta**: saat mengetik karakter kata, `.`, atau `::`, dan lewat Ctrl+Space. Request dikirim **setelah** `didChange` di update yang sama. Ketikan berikutnya cukup memfilter ulang secara lokal (fuzzy, lalu `sortText`); request ulang hanya bila daftarnya `isIncomplete` atau ketikan memulai akses member baru. Atas/Bawah memilih, Enter/Tab menerapkan, Esc menutup.
- **Hover dengan mouse**: `ClickArea` tidak mengirim pesan saat mouse bergerak. Widget itu hanya mencatat posisi dan meminta redraw 400 ms kemudian. Kalau mouse masih diam saat redraw, satu pesan hover dikirim; gerakan berikutnya mengirim satu pesan "selesai". Markdown hover ditampilkan sebagai teks, dengan blok kode memakai font editor.

Tanpa server, scroll, ketik, frame pertama, RAM (37 MiB), dan CPU idle (0%) tidak berubah dibanding build sebelumnya, diukur interleaved.

## Tambahan: format, rename, dan signature help (2026-12-28)

- **Port**:
  - `format`, `rename`, dan `signature_help` mengembalikan id.
  - Jawaban berupa `LanguageEvent::Edits(id, [(file, [TextEdit])])` untuk format dan rename, serta `Signature(id, Option<SignatureHelp>)`.
  - Error dari format dan rename menjadi `Failed(id, pesan)`, misalnya "No references found", lalu ditampilkan ke pengguna.
- **Penerapan edit**: `apply_text_edits` di application mengubah `TextEdit` dari server menjadi satu `Transaction`, sehingga satu format atau rename per file menjadi satu langkah undo. Posisi setelah baris terakhir berarti akhir dokumen; formatter sering mengirim `{line: N, character: 0}`.
- **Format** (Shift+Alt+F, atau Ctrl+Shift+I seperti VS Code di Linux): hasilnya hanya diterapkan bila dokumen belum berubah sejak diminta.
- **Rename** (F2): kotak input muncul di bawah simbol. `WorkspaceEdit` diterima dalam bentuk `changes` maupun `documentChanges` (operasi buat, ganti nama, atau hapus file dilewati). File yang belum terbuka dibuka sebagai tab yang belum disimpan, supaya setiap perubahan bisa diperiksa dan di-undo.
- **Signature help**: diminta saat mengetik `(` atau `,`, dan ditutup oleh `)`, Esc, atau klik. Client tidak mengklaim `labelOffsetSupport`, jadi label parameter berupa teks dan posisinya dicari di dalam signature, tanpa perlu konversi offset.

## Konsekuensi

- Teks penuh per perubahan. Upgrade: sinkronisasi inkremental (range dari `Transaction`) bila file besar terasa lambat.
- Garis bawah diagnostics lurus, belum bergelombang. Hint tidak ditandai.
- Completion hanya untuk kursor utama. Belum ada panel dokumentasi di samping daftar, belum ada sesi snippet (tab-stop), dan belum ada `completionItem/resolve`.
- Hover belum memformat markdown (tebal, tautan, daftar) dan belum berwarna sintaks. Kartu hover tertutup begitu mouse bergerak, termasuk saat bergerak ke arah kartu itu sendiri.
- Belum ada find references, code action, atau inlay hint. Format selalu memakai 4 spasi.
- Rename tidak memakai `prepareRename`. Server yang menolak rename membalas lewat `Failed`.
- Belum ada `settings.json`. Server dipilih dari tabel bawaan dan env var.
- Saat aplikasi ditutup, server di-kill, bukan lewat `shutdown`/`exit`. rust-analyzer juga keluar sendiri bila stdin tertutup.
- rust-analyzer butuh source library standar (`rust-src`) untuk analisis std. Tanpa itu, sebagian diagnostics tetap muncul tapi ada peringatan sysroot.

## Alternatif yang ditolak

- **`lsp-types` + `lsp-server`/`tower-lsp`**: tipe lengkap, tapi menambah dependensi besar (atau tokio) untuk subset kecil yang dipakai. Bisa diadopsi nanti di dalam adapter tanpa mengubah port.
- **Proses server per file atau start saat aplikasi dibuka**: melanggar target startup dan prinsip lazy.
