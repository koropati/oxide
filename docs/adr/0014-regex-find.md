# ADR-0014: `regex` di application untuk Find dengan regular expression

- Status: **Accepted**
- Tanggal: 2026-12-31

## Konteks

Find widget VS Code punya toggle **Use Regular Expression** (Alt+R): pola regex, opsi Match Case dan Whole Word tetap berlaku, dan Replace mengenal grup tangkapan (`$1`, `$0`). Logika pencarian ada di `verdigris-application` (`find_in_document`), yang menurut aturan dependency hanya bergantung pada `verdigris-domain` dan `thiserror`.

Menulis mesin regex sendiri tidak realistis. Crate `regex` sudah ada di build lewat `tree-sitter` (ADR-0004), jadi biner tidak bertambah besar.

## Keputusan

- `verdigris-application` bergantung pada `regex 1.13.2` (MIT/Apache-2.0). Crate ini murni: tanpa IO, tanpa async, tanpa `unsafe` di API publik.
- `FindOptions` mendapat `regex: bool`.
  - Pola dibangun dengan `RegexBuilder`: `case_insensitive` mengikuti Match Case, dan `multi_line` aktif sehingga `^`/`$` berlaku per baris.
  - Whole Word membungkus pola dengan `\b(?:…)\b`.
  - Batas ukuran program dipasang agar pola patologis ditolak, bukan memakan memori.
- Pola yang tidak valid menghasilkan nol match; UI menandainya seperti "No results".
- Replace dalam mode regex mengekspansi `$0`, `$1`, `${name}` per match (`Captures::expand`), serta `\n` dan `\t` seperti VS Code.

## Konsekuensi

- Application kini bergantung pada tiga crate: `verdigris-domain`, `thiserror`, `regex`.
- `regex` menjamin waktu linear terhadap input, jadi mengetik pola apa pun tidak bisa membekukan UI di file besar (beda dengan engine backtracking JavaScript di VS Code).
- Sintaks mengikuti crate `regex`, bukan JavaScript. Tidak ada lookaround dan backreference. `$1abc` dibaca sebagai grup bernama `1abc`, jadi tulis `${1}abc`.
- Search di seluruh workspace (Ctrl+Shift+F) belum memakai regex; akan menyusul lewat fungsi yang sama.
