# ADR-0003: `unicode-segmentation` di domain

- Status: **Accepted**
- Tanggal: 2026-12-27

## Konteks

Cursor yang bergerak per `char` (Unicode scalar) bisa berhenti di tengah satu karakter yang terlihat: emoji ZWJ (👩‍👩‍👧 = 5 char), bendera (2 regional indicator), huruf dengan tanda diakritik gabungan (`e` + U+0301), dan skin tone. Backspace di posisi itu merusak teks. Aturan pemotongannya (UAX #29, extended grapheme cluster) rumit dan berubah tiap versi Unicode, jadi tidak realistis ditulis sendiri.

Aturan dependency di domain: hanya crate murni, dan crate baru wajib lewat ADR.

## Keputusan

- `verdigris-domain` bergantung pada `unicode-segmentation 1.14.0` (MIT/Apache-2.0, tanpa IO, tanpa dependensi transitif).
- `Buffer::prev_boundary`/`next_boundary` memakai `GraphemeCursor` lintas chunk rope, mengikuti contoh resmi `ropey-1.6.1/examples/graphemes_step.rs`, tapi tanpa `unreachable!()`: kasus yang tidak terduga mundur ke langkah satu char.
- `\r\n` adalah satu grapheme menurut UAX #29 (aturan GB3), sehingga penanganan khusus CRLF yang lama tidak diperlukan lagi.
- Klasifikasi kata (Ctrl+←/→) memakai daftar default `editor.wordSeparators` VS Code (`USUAL_WORD_SEPARATORS` di `src/vs/editor/common/core/wordHelper.ts`). Selain whitespace dan separator itu, semuanya karakter kata, termasuk tanda diakritik gabungan, CJK, dan emoji.

## Konsekuensi

- Domain sekarang bergantung pada tiga crate: `ropey`, `thiserror`, `unicode-segmentation`.
- Test mencocokkan setiap batas grapheme pada teks 24 KB (cluster terpotong di batas chunk rope) dengan `grapheme_indices` dari crate itu langsung.
