# ADR-0005: Integrasi git lewat CLI `git`

- Status: **Accepted**
- Tanggal: 2026-12-28

## Konteks

Workbench gaya VS Code butuh status git (warna dan huruf di Explorer, nama branch di status bar), view Source Control (stage, unstage, commit), dan Timeline (riwayat commit file aktif). Target performa tetap: startup < 150 ms, RAM idle < 80 MB, scroll dan ketik tidak boleh melambat.

## Keputusan

- Port `VersionControl` di `verdigris-application` (`status`, `stage`, `unstage`, `commit`, `history`) beserta use case `commit_staged`. Use case ini menolak pesan kosong atau commit tanpa perubahan staged sebelum memanggil VCS, jadi user mendapat alasan yang jelas, bukan pesan error git.
- Adapter `verdigris-git` menjalankan **program `git` milik sistem**, sama seperti VS Code. Perintah yang dipakai:
  - `status --porcelain=v2 -z --branch --untracked-files=all`
  - `add --`
  - `restore --staged --`
  - `commit -F -` (pesan lewat stdin)
  - `log --follow`
- Semua perintah jalan di background (`Task::perform`), jadi UI tidak pernah menunggu git.
- Path dari git (relatif ke toplevel) diubah jadi absolut. Root workspace juga dibuat absolut supaya keduanya bisa dibandingkan.
- Tanpa git terpasang, atau di luar repository: `status` mengembalikan `Ok(None)` dan semua fitur git disembunyikan.

## Keamanan

- Tidak ada shell. Argumen dikirim sebagai array ke `Command`, dan path selalu didahului `--` sehingga nama file yang diawali `-` tidak dibaca sebagai opsi.
- Pesan commit dikirim lewat stdin, bukan argumen, sehingga karakter seperti `$`, `` ` ``, `"` dan baris baru tetap utuh. Ini dibuktikan oleh test round-trip di repository sungguhan.
- `GIT_TERMINAL_PROMPT=0` dan stdin null mencegah git menunggu input (misalnya kredensial) yang tidak terlihat.
- `GIT_OPTIONAL_LOCKS=0` mencegah `status` mengambil lock index, supaya tidak berebut dengan git yang dijalankan user di terminal.
- `core.quotepath=off` dipasang supaya path non-ASCII tidak di-escape.
- Di Windows dipasang `CREATE_NO_WINDOW`, jadi tidak ada jendela konsol yang berkedip.
- Hook git (`pre-commit` dan lainnya) tetap berjalan saat commit, sama seperti di VS Code dan terminal.

## Pengukuran (Linux lokal, release, layar terkunci, interleaved dengan build sebelumnya)

| | Sebelum | Sesudah |
|---|---|---|
| Frame pertama | 78–101 ms | 82–86 ms |
| RAM idle | 34 MiB | 34 MiB |
| Scroll per frame (main.rs, 1080p) | 19,9–20,0 ms | 21,0–21,1 ms |
| Ketik per frame | 2,0 ms | 2,1–2,2 ms |

Scroll naik sekitar 1 ms (~5%). Penyebabnya panel Timeline (50 entri) yang ikut digambar ulang di sidebar, karena renderer CPU menggambar ulang seluruh jendela setiap frame.

## Konsekuensi

- Butuh git ≥ 2.23 (`git restore`). Untuk git yang lebih lama, operasi gagal dengan pesan dari git di panel Output.
- Belum ada file watcher. Perubahan dari luar Verdigris baru terlihat setelah refresh berikutnya: simpan file, buka Source Control, atau tombol refresh.
- Belum ada diff view, branch switch, push/pull, stash, atau discard changes.
- Root yang dibuka lewat symlink bisa tidak cocok dengan toplevel git yang sudah di-resolve. Kalau ini terjadi, canonicalize kedua sisi.
- Setiap `status` memanggil satu proses git (~2,5 ms untuk repo ini, 55 file, di background). Untuk repo besar ada beberapa upgrade yang bisa dipertimbangkan: `core.fsmonitor`, `--untracked-files=normal`, atau debounce.

## Alternatif yang ditolak

- **git2 (libgit2)**: menambah dependensi C (libgit2, dan OpenSSL di Linux) serta waktu build. Perilakunya juga sering berbeda dari git yang dipakai user, misalnya pada hook, `includeIf`, credential helper, dan fsmonitor.
- **gix (gitoxide)**: Rust murni, tapi dukungan status, index, dan commit masih berkembang, dan crate-nya besar. Layak dievaluasi ulang untuk status yang sangat sering dipanggil (misalnya highlight baris berubah di gutter), di belakang port yang sama.
