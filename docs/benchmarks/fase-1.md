# Benchmark Fase 1

Tanggal: 2026-12-27. Mesin: Intel Core i7-13650HX (20 thread), RAM 11 GiB, Linux 7.3 (CachyOS), Rust 1.100.1, build `--release`.

## Cara menjalankan

```sh
cargo bench -p verdigris-application --bench editing
```

Corpus: baris mirip kode (indentasi, non-ASCII, emoji), diulang sampai 100 MiB (1,39 juta baris).

## Hasil criterion

Median dari interval criterion.

| Benchmark | Waktu | Catatan |
|---|---|---|
| 100mb / open (decode UTF-8 + bangun rope) | 116 ms | ~860 MiB/s |
| 100mb / save (encode ke bytes) | 22,6 ms | ~4,3 GiB/s; belum termasuk tulis ke disk |
| 100mb / ketik 1 char di tengah file | 1,4 µs | |
| 100mb / goto baris:kolom di tengah file | 0,24 µs | |
| 10k cursor / ketik | 2,6 ms | sebelum perbaikan: 140 ms |
| 10k cursor / backspace | 4,3 ms | sebelum perbaikan: 84 ms |
| 10k cursor / gerak ke bawah | 10,7 ms | |
| 10k cursor / word right + extend | 4,2 ms | |
| 10k cursor / undo | 2,7 ms | |

Semua operasi 10k cursor di bawah anggaran satu frame (16 ms).

### Perbaikan yang ditemukan benchmark

Mengetik dengan 10k cursor awalnya 140 ms, sedangkan undo edit yang sama hanya 2,7 ms. Bedanya ada di pemetaan cursor: `Transaction::map` memindai semua edit untuk setiap posisi, jadi O(cursor × edit), sekitar 2×10⁸ langkah. `Transaction::map_many` memetakan semua posisi dalam satu sapuan terurut, O((n + m) log n). Hasilnya diuji setara dengan `map` untuk setiap offset.

## Memori dan waktu CLI pada file 100 MiB

Diukur dengan `ru_maxrss` dari `wait4` (puncak RSS proses), 3 kali per skenario, binary `verdigris-cli` release.

| Skenario | Wall time | Puncak RSS |
|---|---|---|
| Buka, lalu cetak seluruh teks ke stdout | 0,18–0,21 s | 218–219 MiB |
| Buka, `goto` baris tengah, ketik 1 char, `save` (atomik) | 0,26–0,28 s | 219–220 MiB |

Puncak sekitar 2× ukuran file. Saat buka, isi file mentah (`Vec<u8>`) dan rope hidup bersamaan; saat simpan, rope dan hasil encode hidup bersamaan. Ini batasan yang sudah ditandai `// LIMIT:` di `Document::from_bytes`/`to_bytes`. Perbaikannya (streaming baca lewat `Rope::from_reader`, streaming tulis lewat port yang menerima writer) mengubah port `FileSystem`, jadi ditunda sampai ada kebutuhan file yang jauh lebih besar. Untuk file 1 GiB, puncaknya sekitar 2 GiB.

## Kriteria keluar Fase 1

- [x] Buka, edit, dan simpan file 100 MB lewat CLI tanpa memblok: 0,27 s total
- [x] Benchmark tercatat (dokumen ini)
