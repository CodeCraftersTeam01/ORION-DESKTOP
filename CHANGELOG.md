# Changelog

## [v1.0.3] - 2026-12-05

### Fitur Baru
- **Eksekusi Background Per-Sesi & Proteksi Tutup Jendela**: Agen AI kini tetap berjalan di latar belakang saat berpindah obrolan, membuka Pengaturan, atau menutup jendela aplikasi di macOS (klik ikon Dock untuk membuka kembali), dengan indikator titik 2×2 berdenyut di sidebar kiri pada sesi aktif.
- **Status Aktivitas Real-Time & Timer Live**: Footer eksekusi kini menampilkan pekerjaan nyata yang sedang dijalankan agen beserta durasi waktu berjalan secara real-time, menggantikan teks placeholder generik.
- **Built-In Skills Otomatis**: Menyertakan 12 skill bawaan (`graphify`, `superpowers`, `ponytail`, `antislop*`) yang otomatis disiapkan pada instalasi baru ke `~/.orion-cli/agent/skills`.
- **Sinkronisasi Thinking & Provider ke CLI**: Dukungan thinking/reasoning untuk semua model modern & kustom beserta sinkronisasi otomatis provider dan effort ke `~/.orion-cli/agent/models.yml`.

### Perbaikan
- **Checklist Tunggal Persisten & Anti-Reset**: Satu kartu daftar tugas live di bagian bawah timeline dengan animasi titik 2×2 pada item `in_progress`, serta aturan anti-reset agar AI langsung memperbaiki hunk `edit` yang gagal tanpa mengulang dari awal.
- **Akses File Viewer Lintas Workspace & Tab Files Sinkron**: File Viewer dapat membuka file di luar root workspace (`../`, path absolut, `~/...`) dan memotong range baris (`:1-65`), sementara tab `Files` selalu memuat folder project aktif.
- **Animasi Panel Kanan Smooth**: Transisi buka-tutup panel kanan diperhalus dengan kurva `cubic-bezier(0.22, 1, 0.36, 1)`.

## [v1.0.2] - 2026-12-04

### Perbaikan
- **Auto-Update Restart Anti-Hang (macOS, Windows, Linux)**: Mematikan worker RPC/workspace dengan timeout aman sebelum restart, menjalankan `app.restart()` pada main thread (macOS & Linux), serta menyerahkan relaunch ke installer MSI/NSIS di Windows agar tidak terjadi *Not Responding* atau race condition.
- **Pelaporan Error Pemeriksaan Pembaruan**: Menampilkan pesan error spesifik (termasuk HTTP 404 jika rilis tidak dapat diakses) di halaman **Pembaruan Sistem** beserta tombol **Coba Lagi** dan **Unduh Manual**.

## [v1.0.1] - 2026-12-04

### Fitur Baru
- **GitHub Releases Auto-Updater**: Cek pembaruan otomatis ke repositori `CodeCraftersTeam01/ORION-DESKTOP`, progres unduhan real-time, verifikasi tanda tangan minisign, dan instalasi otomatis + restart aplikasi.
- **Mode Code vs Work**: Pemisahan nyata antara mode `Code` (agen coding penuh dengan workspace proyek) dan mode `Work` (asisten dokumen, riset, analisis, dan rencana kerja dengan tampilan monokrom bersih tanpa panel developer).
- **Split File Explorer (Open File + Workspace Tree)**: Tab `Files` di panel kanan kini menampilkan kanvas `Open File` di sisi kiri dan pohon folder/file workspace interaktif di sisi kanan (`/api/workspace/tree`).
- **Auto-Minimize Sidebar Pengaturan**: Sidebar kiri otomatis mengecil ke rail ikon saat membuka Pengaturan dan kembali ke kondisi semula saat kembali ke Chat.

### Perbaikan
- **Pemisahan Thinking & Jawaban di Mode Work**: Token reasoning/thinking kini selalu masuk ke blok `ThoughtBlock` terpisah di mode `Work`, serta membersihkan prefix internal pada judul sesi sidebar.
- **Indikator `Working...` & Tabel Markdown**: Memperbaiki posisi `Working...` agar tidak menumpuk dengan indikator loading awal, serta memperbaiki parser tabel Markdown untuk tabel dengan baris kosong antar-baris atau CRLF.

## [v1.0.0] - 2026-12-04

- Rilis perdana **Orion Desktop** lintas platform (macOS Apple Silicon & Intel, Windows, Linux).
- Composer terpadu dengan maskot interaktif Orion dan efek Max Cosmic Wave.
