# ADR-0015: Hapus ke trash OS tanpa crate

- Status: **Accepted**
- Tanggal: 2026-12-31

## Konteks

Explorer VS Code menghapus ke trash OS (bisa dipulihkan) dan menyediakan "Delete Permanently" terpisah. Port `FileSystem` sudah punya `remove`, tetapi itu permanen. Crate `trash` (5.4.2) mencakup ketiga OS, namun deskripsinya sendiri menyebut *unmaintained*, dan default-nya menarik `jiff` serta dependensi COM di Windows.

## Keputusan

- `FileSystem::trash(path)` ditambahkan ke port; adapter `verdigris-fs` mengimplementasikannya tanpa crate baru:
  - **Linux/BSD:** spesifikasi freedesktop.org Trash (home trash). Berkas `.trashinfo` dibuat lebih dulu dengan `create_new`, sehingga nama di trash diklaim secara atomik dan tidak pernah menimpa. Barulah file dipindah dengan `rename`. `Path` di-percent-encode, dan file manager bisa memulihkannya.
  - **macOS:** Finder lewat `osascript`. Path dikirim sebagai argumen `argv`, tidak disisipkan ke skrip.
  - **Windows:** Recycle Bin lewat PowerShell `Microsoft.VisualBasic.FileIO.FileSystem`. Path dikirim lewat variabel lingkungan, tidak disisipkan ke skrip.
- Explorer: Delete memindahkan ke trash, sedangkan Explorer: Delete Permanently memakai `remove`. Keduanya meminta konfirmasi dua kali.
- Bila trash gagal, tidak ada fallback diam-diam ke hapus permanen. Pesannya menyarankan Delete Permanently.

## Konsekuensi

- Tidak ada dependensi baru. Pola "pakai alat sistem" sama dengan git (ADR-0005).
- Batasan Linux: hanya home trash. File di device lain gagal dengan pesan jelas (spesifikasi memakai `$topdir/.Trash-$uid` untuk itu), dan `DeletionDate` ditulis dalam UTC.
- Jalur macOS dan Windows hanya dikompilasi di build rilis 3 OS. Pengujian otomatisnya ada di Linux (direktori trash sementara, bukan trash user).
