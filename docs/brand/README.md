# Brand Verdigris

<img src="verdigris-wordmark-light.svg" alt="Verdigris" width="420">

## Nama

**Verdigris** adalah lapisan hijau-biru yang terbentuk saat tembaga teroksidasi, patina yang sama di atap tembaga tua dan Patung Liberty. Nama ini tetap satu keluarga dengan asal proyek (oxide, rust, logam yang menua dengan baik) tanpa meminjam nama orang lain.

Nama awal proyek, "Oxide", diganti karena riset menemukan:
- "OXIDE" adalah merek dagang terdaftar milik Oxide Computer Company (USPTO, No. Reg. 7255541), yang mencakup perangkat lunak, dan perusahaan itu identik dengan Rust.
- Sudah ada editor Rust lain bernama "Oxide Editor".

Kandidat lain yang dicek dan dibuang: **Patina** (sudah dipakai repo lain), **Kiln** (sudah dipakai bahasa pemrograman beserta studio-nya). Untuk "Verdigris" tidak ditemukan editor kode dengan nama yang sama (pencarian web, 2026-12-27). Pemeriksaan merek dagang formal belum dilakukan.

## Tagline

**Fast to open. Light to keep open.**

Menjawab dua keluhan pengguna editor berbasis Electron: waktu buka, dan beban saat editor dibiarkan terbuka seharian.

| Varian | Kapan dipakai |
|---|---|
| *Your editor, without the weight.* | Ruang sempit (bio media sosial, kartu link) |
| *Opens in 60 ms. Idles at 27 MB.* | Subjudul berisi bukti; perbarui angkanya tiap rilis dari hasil `scripts/measure_ui.py` |
| *All the editor. None of the Electron.* | **Belum dipakai.** Klaim "all the editor" baru boleh setelah fitur setara |

Deskripsi satu kalimat (GitHub, README, katalog paket):

> Verdigris is an open-source code editor for Linux, macOS and Windows, written in Rust: it opens in about 60 ms, idles at around 27 MB of RAM, and never touches your GPU.

## Suara merek

- **Angka, bukan kata sifat.** "Opens in 60 ms", bukan "blazingly fast". Setiap angka harus bisa diulang dengan `scripts/measure_ui.py`, dan disebut cara mengukurnya.
- **Jujur soal yang belum ada.** Fitur yang direncanakan ditulis sebagai rencana, bukan sebagai fitur.
- **Tenang dan kering.** Patina terbentuk pelan dan tahan lama. Tidak ada tanda seru, tidak ada "revolusioner".
- **Bahasa developer.** "Startup", "RAM", "multi-cursor"; hindari jargon pemasaran ("seamless", "next-gen").

## Logo

| Berkas | Untuk |
|---|---|
| `verdigris-icon.svg` | Ikon aplikasi, favicon, avatar (sudah dengan latar) |
| `verdigris-mark.svg` | Simbol tanpa latar, di atas permukaan gelap |
| `verdigris-mark-light.svg` | Simbol tanpa latar, di atas permukaan terang |
| `verdigris-wordmark.svg` | Simbol + nama, di atas permukaan gelap |
| `verdigris-wordmark-light.svg` | Simbol + nama, di atas permukaan terang |

**Konsep:** satu huruf V dari dua logam. Lengan kanan tembaga, lengan kiri verdigris (tembaga yang sudah berpatina), bertemu di titik bawah. Hanya dua goresan tebal, jadi tetap terbaca di 16 px.

Aturan:
- Pakai V tunggal. Jangan menambah goresan atau garis tegak di sampingnya, karena terbaca "VI" (nama editor vi). Konsep awal dengan kursor teks dibuang karena masalah ini.
- Jangan menukar warna kedua lengan, menambah gradasi, bayangan, atau outline.
- Ruang kosong di sekeliling simbol minimal setebal satu goresan.
- Wordmark selalu huruf kecil: `verdigris`.
- Teks wordmark sudah dikonversi ke path dari JetBrains Mono SemiBold v2.304 (OFL), sehingga tampil sama tanpa font terpasang.

## Warna

| Token | Hex | Peran |
|---|---|---|
| `verdigris-300` | `#2DD4BF` | Warna utama di permukaan gelap; teks/aksen |
| `verdigris-500` | `#0D9488` | Isi tombol/elemen besar |
| `verdigris-700` | `#0F766E` | Warna utama di permukaan terang |
| `copper-500` | `#B87333` | Aksen tembaga (copper klasik) |
| `copper-300` | `#E0A06A` | Aksen tembaga untuk teks kecil di permukaan gelap |
| `copper-700` | `#8A4B1F` | Aksen tembaga di permukaan terang |
| `night` | `#0F172A` | Latar gelap |
| `slate` | `#94A3B8` | Teks redup di permukaan gelap |
| `paper` | `#F8FAFC` | Teks di permukaan gelap |
| `mint` | `#F0FDFA` | Latar terang |
| `ink` | `#134E4A` | Teks di permukaan terang |

Kontras (WCAG 2.x, dihitung, bukan diperkirakan):

| Pasangan | Rasio | Teks kecil (4.5:1) |
|---|---|---|
| `paper` di `night` | 17,06 | ya |
| `verdigris-300` di `night` | 9,59 | ya |
| `night` di `verdigris-300` (tombol) | 9,59 | ya |
| `copper-300` di `night` | 8,00 | ya |
| `slate` di `night` | 6,96 | ya |
| `verdigris-500` di `night` | 4,77 | ya |
| `copper-500` di `night` | 4,71 | ya |
| `ink` di `mint` | 9,09 | ya |
| `copper-700` di `mint` | 6,48 | ya |
| `verdigris-700` di `mint` | 5,25 | ya |
| `verdigris-500` di `mint` | 3,59 | **tidak**: hanya elemen besar/ikon |

Arah palet berasal dari basis data palet `ui-ux-pro-max` (teal `#0D9488` / `#2DD4BF` + aksen amber), dengan tembaga digeser ke copper klasik `#B87333` agar sesuai makna nama, dan netral gelap dari gaya Dark Mode (OLED) untuk developer tools.

## Tipografi

| Peran | Font | Lisensi |
|---|---|---|
| Wordmark, judul, kode | JetBrains Mono (SemiBold untuk wordmark) | OFL 1.1 |
| Teks/UI | IBM Plex Sans | OFL 1.1 |

Keduanya bebas dipakai dan dibundel di proyek open source.
