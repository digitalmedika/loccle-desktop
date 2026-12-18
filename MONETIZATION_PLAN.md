# Loccle Desktop — Monetization, Billing & Usage-Based LLM Plan

**Tanggal** · 18 Desember 2026  
**Target Sistem** · Loccle Desktop (Rust/GPUI) + Appwrite (Auth, Databases, Functions, Sites) + LiteLLM Proxy (`https://api.loccle.com/`) + Payment Gateway Doit.id (`https://pay.doit.id/`, QRIS Only)

---

## 1. Ringkasan Eksekutif & Prinsip Utama

Dokumen ini merancang arsitektur monetisasi **Loccle Desktop** dengan model **Prepaid Saldo / Pay-As-You-Go murni berbasis `max_budget` LiteLLM** (tanpa sistem paket/`plans`). Selama akun pengguna memiliki saldo mencukupi, pengguna bebas memakai **semua model** yang tersedia di LiteLLM Proxy (`https://api.loccle.com/v1`).

### Prinsip Non-Negotiable
1. **Akses Tanpa Login Tetap Ada (Guest-First Local Mode)**  
   Pengguna tetap dapat menekan **Skip** saat startup dan memakai Loccle Desktop tanpa akun menggunakan Demo Model atau **BYOK (Bring Your Own Key)** via `Provider settings` / `.env`, termasuk seluruh skill lokal (Edit Image lokal, Excel/Word OOXML, Motion FFmpeg, Coding dengan provider sendiri). Workspace lokal (`workspace.json`) tetap berada di perangkat pengguna.
2. **Wajib Login untuk Top-Up & Memakai Saldo Loccle Cloud**  
   Untuk melakukan top-up saldo, melihat riwayat pembayaran/pemakaian, dan memakai endpoint `https://api.loccle.com/v1`, pengguna wajib login menggunakan **Appwrite Auth** (`APPWRITE_ENDPOINT`, `APPWRITE_PROJECT_ID`, `APPWRITE_OAUTH_PROVIDER`). Pengguna yang awalnya memilih **Skip** tetap bisa login kapan saja dari dalam aplikasi tanpa perlu restart.
3. **Tanpa Plan — Murni Saldo `max_budget` untuk Semua Model**  
   Tidak ada tabel `plans`, tidak ada kunci tier model, dan tidak ada reset paket bulanan. Pengguna cukup melakukan **Top Up QRIS** (pilih nominal cepat atau ketik nominal dalam batas min–maks) → saldo dikonversi ke `max_budget` (USD) pada Virtual Key LiteLLM milik user → berlaku untuk **semua model** di LiteLLM hingga saldo habis.
4. **Zero Master Secret di Aplikasi Desktop**  
   `LITELLM_MASTER_KEY`, `DOIT_API_KEY`, `DOIT_WEBHOOK_SECRET`, dan `APPWRITE_API_KEY` **hanya disimpan di environment variables Appwrite Functions**. Aplikasi desktop hanya pernah menerima **LiteLLM Virtual Key milik pengguna tersebut** yang sudah dibatasi `max_budget` dan rate limit global.
5. **QRIS Only & Server-Authoritative Fulfillment**  
   Pembayaran hanya mendukung jalur `rail: "qris"` di Doit.id. Penambahan `max_budget` **hanya boleh dipicu oleh verifikasi server-side** (webhook HMAC-SHA256 valid dari Doit.id atau rekonsiliasi server-to-server ke `GET /v1/payments/{id}`), tidak pernah berdasarkan klaim dari client desktop.

---

## 2. Model Bisnis & Mekanisme Saldo (`max_budget` LiteLLM)

### Cara Kerja Pemotongan Saldo Berdasarkan Token
Di LiteLLM Proxy, pemakaian setiap request dihitung otomatis dari jumlah token input & output (serta biaya gambar bila memakai endpoint image), lalu dikonversi menjadi **`spend` (USD)** dan dibandingkan terhadap **`max_budget` (USD)**:

```text
biaya_request (USD) = (input_tokens × input_cost_per_token)
                    + (output_tokens × output_cost_per_token)

spend_kumulatif    += biaya_request
```

- Selama `spend_kumulatif < max_budget`, pengguna bebas memilih **model mana pun** yang tersedia di `https://api.loccle.com/v1/models` (model cepat/murah sampai model coding/reasoning premium).
- Saat `spend_kumulatif >= max_budget`, LiteLLM otomatis menolak request berikutnya dengan **`HTTP 422 (budget_exceeded)`**.
- Saat pengguna top-up lagi via QRIS, `max_budget` dinaikkan secara kumulatif (`budget_duration` tidak diset / tanpa reset), sehingga sisa saldo tidak pernah hangus.

### Konversi Top-Up IDR → `max_budget` (USD)

Karena pembayaran QRIS Doit.id menggunakan **IDR** sedangkan `max_budget` LiteLLM memakai **USD**, Appwrite Function menghitung nilai kredit USD secara deterministik di server saat order dibuat:

- **Batas nominal top-up** (dikonfigurasi lewat env var Appwrite Function):
  - `MIN_TOPUP_IDR` (contoh: `10000` atau `20000`)
  - `MAX_TOPUP_IDR` (contoh: `5000000`)
  - `TOPUP_STEP_IDR` (contoh: `1000` — harus kelipatan Rp 1.000)
  - `PRESET_TOPUP_IDR` (pilihan tombol cepat di UI, mis. `[25000, 50000, 100000, 250000]`)
- **Rumus konversi (pilih salah satu strategi margin agar tidak *double-margin*):**
  1. **Opsi 1 — Margin di Harga Model LiteLLM (`model_info`):** *(Paling fleksibel untuk multi-model)*  
     Atur `input_cost_per_token` & `output_cost_per_token` di `config.yaml` LiteLLM sudah termasuk margin jual (misal +30% dari modal upstream). Konversi di Appwrite cukup:
     ```text
     net_idr      = amount_idr - estimasi_mdr_qris
     credited_usd = floor_4_dec(net_idr / FX_RATE_IDR_PER_USD)
     ```
  2. **Opsi 2 — Margin di Konversi Top-Up:**  
     LiteLLM memakai harga modal asli upstream; margin diambil saat konversi top-up:
     ```text
     net_idr      = amount_idr - estimasi_mdr_qris
     credited_usd = floor_4_dec((net_idr / FX_RATE_IDR_PER_USD) / (1 + MARGIN_RATE))
     ```
- **Tampilan Saldo di UI:**  
  Tampilkan sisa saldo secara ramah kepada pengguna, misalnya estimasi **Rupiah** (`(max_budget - spend) × FX_RATE_IDR_PER_USD`) disertai angka USD presisi di detail akun agar transparan.

---

## 3. Arsitektur Sistem End-to-End

### Diagram Arsitektur & Batas Keamanan

```mermaid
flowchart LR
    subgraph Client["Perangkat Pengguna — Loccle Desktop (Rust/GPUI)"]
        Guest["Mode Guest / BYOK\n(Skip Login · Lokal)"]
        AuthMod["Appwrite Auth Module\n(src/auth.rs · OAuth2 + JWT)"]
        BillingUI["Wallet & Top-Up QRIS UI\n(In-App QR / Link ke Appwrite Site)"]
        AgentRT["Loccle SDK Runtime\n(Chat & Image Provider)"]
    end

    subgraph Appwrite["Backend Appwrite"]
        AWAuth["Appwrite Auth\n(OAuth2 Google/dll)"]
        AWSite["Appwrite Site\n(billing.loccle.com — Opsional/Portal)"]
        AWFunc["Appwrite Functions\n(Server-Only Secrets:\nLITELLM_MASTER_KEY,\nDOIT_API_KEY,\nDOIT_WEBHOOK_SECRET)"]
        AWDB[("Appwrite Databases\nuser_wallets · payment_orders\ncredit_ledger · webhook_events")]
    end

    subgraph Infra["Layanan Eksternal"]
        Doit["Doit.id Payment Gateway\nhttps://pay.doit.id/v1/payments\n(QRIS Only)"]
        LiteLLM["LiteLLM Proxy + PostgreSQL\nhttps://api.loccle.com"]
        Upstream["Upstream LLM & Image Providers\n(OpenAI / Anthropic / Gemini / dll)"]
    end

    Guest -->|BYOK / Demo| AgentRT
    AuthMod <-->|OAuth2 Loopback + JWT| AWAuth
    BillingUI -->|Authenticated JWT| AWFunc
    BillingUI -.->|Buka Browser| AWSite
    AWSite -->|Session / JWT| AWFunc

    AWFunc <--> AWDB
    AWFunc -->|"POST /v1/payments · GET"| Doit
    Doit -->|"Webhook HMAC payment.paid"| AWFunc
    AWFunc -->|"Admin API + LITELLM_MASTER_KEY\n/key/generate · /key/update · /key/info"| LiteLLM

    AgentRT -->|"Virtual Key User (All Models)\nGET /v1/models\nPOST /v1/chat/completions\nPOST /v1/images/*"| LiteLLM
    LiteLLM <--> Upstream
```

### Alur Top-Up QRIS Hingga Siap Pakai (Sequence)

```mermaid
sequenceDiagram
    actor User as Pengguna
    participant App as Loccle Desktop / Appwrite Site
    participant Fn as Appwrite Functions
    participant DB as Appwrite DB
    participant Doit as Doit.id API
    participant LLM as LiteLLM Proxy

    User->>App: Pilih / ketik nominal Top Up & klik "Bayar via QRIS"
    Note over App: Jika belum login → arahkan ke Appwrite Login dulu
    App->>Fn: POST /orders/qris (X-Appwrite-JWT, amount_idr)
    Fn->>Fn: Validasi MIN/MAX/step & hitung credit_usd
    Fn->>DB: Buat payment_orders (status=pending, amount_idr, credit_usd)
    Fn->>Doit: POST /v1/payments (amount, rail="qris", reference=order_id, Idempotency-Key)
    Doit-->>Fn: { id, status:"pending", qr_content, hosted_url, expires_at }
    Fn->>DB: Simpan doit_payment_id, qr_content, hosted_url, expires_at
    Fn-->>App: Kembalikan order_id, qr_content, amount_idr, credit_usd, expires_at, hosted_url

    App-->>User: Render QRIS (in-app / web) + timer + polling status
    User->>Doit: Scan & bayar QRIS dari e-wallet / m-banking

    Doit->>Fn: POST webhook-doit (event="payment.paid", HMAC signature)
    Fn->>Fn: Verifikasi HMAC-SHA256 (t + "." + rawBody)
    Fn->>DB: Cek idempotensi (credit_applied == false)
    alt User belum punya Virtual Key
        Fn->>LLM: POST /key/generate (max_budget=credit_usd, all models, rate limits)
        LLM-->>Fn: { key: "sk-..." }
        Fn->>DB: Enkripsi key & simpan user_wallets
    else User sudah punya Virtual Key
        Fn->>LLM: GET /key/info + POST /key/update (max_budget=new_max_budget)
        LLM-->>Fn: 200 OK
        Fn->>DB: Update user_wallets.total_credited_usd
    end
    Fn->>DB: Insert credit_ledger & update payment_orders (status=paid, credit_applied=true)
    Fn-->>Doit: 200 OK

    App->>Fn: Polling GET /status atau POST /orders/:id/check
    Fn-->>App: status="paid" + sisa saldo terbaru
    App->>Fn: POST /runtime-credentials
    Fn-->>App: { base_url: "https://api.loccle.com/v1", api_key: virtual_key }
    App->>LLM: GET /v1/models (Bearer virtual_key)
    LLM-->>App: Daftar semua model aktif
    App-->>User: Loccle Cloud aktif & bebas pilih semua model
```

---

## 4. Opsi Tampilan QRIS: In-App Desktop vs Appwrite Site

User menginginkan pembayaran QRIS dapat ditampilkan di **Loccle Desktop** atau **redirect ke Appwrite Site**. Berikut evaluasi kedua pendekatan:

| Kriteria | Opsi A: QRIS Native di Loccle Desktop | Opsi B: Redirect ke Appwrite Site | Opsi C: Hybrid (Rekomendasi) |
| :--- | :--- | :--- | :--- |
| **Pengalaman Pengguna (UX)** | Paling mulus: modal QR langsung muncul di aplikasi, tinggal scan dari HP, saldo masuk otomatis dan chat langsung jalan. | Pindah ke browser, perlu sesi login web, lalu kembali ke desktop. | Top-up cepat langsung di modal QRIS Desktop; portal web untuk riwayat lengkap, bukti bayar, & fallback browser. |
| **Kompleksitas Implementasi** | Ringan: tambah crate `qrcode` + modal top-up di `src/ui/billing.rs` (karena tidak ada halaman katalog plan kompleks, cukup input/tombol nominal + QR!). | Cepat untuk web portal, tapi tetap perlu tombol refresh/sync di desktop. | Keduanya memakai endpoint Appwrite Function `billing-api` yang sama persis. |
| **Fallback jika QR gagal render** | Tombol "Buka di Browser (`hosted_url`)" sebagai cadangan. | Langsung memakai web UI + `qr_content` / `hosted_url`. | Punya fallback berlapis (in-app QR → Appwrite Site → `hosted_url` Doit.id). |

### Detail Teknis Render QRIS Native di Loccle Desktop (Opsi A/C)
- `Cargo.toml` sudah memuat `image` (`png`) dan `resvg`, serta `gpui_kit::img(...)` / `svg()`.
- Tambahkan crate ringan `qrcode` untuk merender string `qr_content` dari Doit.id menjadi gambar QR (background putih + *quiet zone*) langsung di modal GPUI.
- Modal menampilkan: tombol nominal cepat (Rp 25k / 50k / 100k / 250k) + input nominal kustom, estimasi kredit, gambar QRIS, *countdown* masa aktif QR (~10 menit), tombol **Perbarui QR** (`regenerate-qr`), tombol **Cek Status**, dan link **Buka di Browser**.

### Detail Teknis Redirect ke Appwrite Site (Opsi B/C)
- Host web portal billing di **Appwrite Sites** (mis. `https://billing.loccle.com`).
- Dari Loccle Desktop, tombol **Top Up / Riwayat Saldo** membuka URL Appwrite Site via `open::that_detached(...)` (sudah tersedia di `Cargo.toml`).
- Setelah pembayaran lunas di web, Appwrite Site menampilkan konfirmasi lunas (opsional redirect ke callback loopback `http://127.0.0.1:<port>/billing/done`), dan Loccle Desktop otomatis memuat ulang saldo saat window kembali aktif atau saat user klik **Refresh Saldo**.

---

## 5. Desain Backend Appwrite

### 5.1 Konfigurasi Auth & Platform
- **Project:** Memakai konfigurasi Appwrite yang sudah ada di `.env` (`APPWRITE_ENDPOINT`, `APPWRITE_PROJECT_ID`, `APPWRITE_OAUTH_PROVIDER`).
- **Platforms terdaftar di Appwrite Console:**
  1. Web Platform: `127.0.0.1` (sudah dipakai untuk loopback OAuth callback Loccle Desktop).
  2. Web Platform: domain Appwrite Site (mis. `billing.loccle.com` / `*.appwrite.network`) jika memakai web portal.
- **Autentikasi Desktop → Appwrite Functions:**
  - Setelah OAuth berhasil di `src/auth.rs`, desktop memegang Appwrite session cookie (`a_session_<project_id>`).
  - Desktop memanggil `POST {APPWRITE_ENDPOINT}/account/jwt` untuk mendapatkan JWT berdurasi 15 menit (di-cache di memori ~12 menit), lalu mengirimkannya ke Appwrite Function melalui header `x-appwrite-user-jwt`.
  - Di dalam Appwrite Function, identitas pengguna **selalu diambil dari header terverifikasi Appwrite (`x-appwrite-user-id`)** — tidak pernah mempercayai `user_id` dari body request.

### 5.2 Skema Database (`loccle_billing`) — 4 Collection (Tanpa `plans`)

> **Aturan Permission Ketat:** Semua collection bersifat **server-write only** (hanya ditulis oleh Appwrite Functions memakai Server API Key). Collection sensitif (`user_wallets`, `webhook_events`) memiliki permission **kosong untuk client** (tidak bisa dibaca langsung via Client SDK).

#### 1. `user_wallets`
| Field | Tipe | Keterangan |
| :--- | :--- | :--- |
| `$id` | string | Sama dengan `appwrite_user_id` (jaminan 1 wallet & 1 virtual key per user) |
| `user_id` | string (unique index) | Appwrite User ID |
| `litellm_key_alias` | string | Alias deterministik, mis. `loccle_usr_<user_id>` |
| `litellm_key_encrypted` | string | Virtual key LiteLLM terenkripsi AES-256-GCM (base64 `iv:tag:ciphertext`) |
| `litellm_key_prefix` | string | 8 karakter awal untuk tampilan/debug aman (mis. `sk-9f3a...`) |
| `total_credited_usd` | float | Total akumulasi kredit USD (source of truth dasar untuk `max_budget`) |
| `last_synced_spend_usd` | float | Cache `spend` terakhir dari LiteLLM |
| `last_synced_at` | datetime | Waktu sinkronisasi terakhir |
| `status` | enum | `active` · `exhausted` · `suspended` |

#### 2. `payment_orders`
| Field | Tipe | Keterangan |
| :--- | :--- | :--- |
| `$id` | string | Order ID / `reference` unik, mis. `LOC-20261218-8F3A2C` |
| `user_id` | string (index) | Appwrite User ID pembeli |
| `amount_idr` | integer | Nominal top-up IDR yang dibayar user (tervalidasi min–maks) |
| `fx_rate_snapshot` | float | Kurs IDR/USD yang berlaku saat order dibuat (untuk audit) |
| `credit_usd` | float | Snapshot nilai kredit USD yang dikunci saat order dibuat |
| `doit_payment_id` | string (unique index) | ID transaksi dari Doit.id (`pay_...`) |
| `rail` | string | Selalu `"qris"` |
| `qr_content` | string (nullable) | String EMVCo QRIS terakhir |
| `hosted_url` | string | URL halaman bayar bawaan Doit.id (fallback) |
| `status` | enum | `pending` · `paid` · `expired` · `failed` · `refunded` |
| `credit_applied` | boolean | **Kunci idempotensi**: `true` setelah `max_budget` LiteLLM & `credit_ledger` diperbarui |
| `late_payment` | boolean | Menandai webhook `payment.paid` dengan flag `bayar_telat` |
| `expires_at` | datetime | Batas waktu tagihan dari Doit.id |
| `paid_at` | datetime (nullable) | Waktu lunas |
| `created_at` | datetime | Waktu pembuatan order |

#### 3. `credit_ledger`
| Field | Tipe | Keterangan |
| :--- | :--- | :--- |
| `$id` | string | ID unik auto-generated |
| `user_id` | string (index) | Appwrite User ID |
| `entry_type` | enum | `topup` · `promo_bonus` · `manual_adjustment` · `refund` |
| `order_id` | string (nullable, unique per `topup`) | Referensi ke `payment_orders.$id` |
| `amount_idr` | integer | Nominal IDR terkait (`0` untuk bonus/adjustment) |
| `delta_usd` | float | Penambahan/pengurangan `max_budget` dalam USD |
| `max_budget_after_usd` | float | Nilai `max_budget` LiteLLM setelah mutasi diterapkan |
| `note` | string | Catatan audit |
| `created_at` | datetime | Timestamp |

#### 4. `webhook_events`
| Field | Tipe | Keterangan |
| :--- | :--- | :--- |
| `$id` | string | Hash deterministik (`provider + payment_id + event + timestamp`) |
| `provider` | string | `"doit"` |
| `event_type` | string | `"payment.paid"` · `"payment.expired"` |
| `doit_payment_id` | string (index) | ID pembayaran Doit.id |
| `reference` | string (index) | `order_id` |
| `signature_valid` | boolean | Hasil verifikasi HMAC |
| `processed` | boolean | Status pemrosesan |
| `error_message` | string (nullable) | Detail error bila gagal untuk investigasi/replay |
| `received_at` | datetime | Timestamp diterima |

### 5.3 Daftar Appwrite Functions

Semua function di-deploy memakai Node.js / TypeScript runtime dengan environment variables server-side:
- `APPWRITE_API_KEY` (scope: Databases & Users)
- `LITELLM_BASE_URL=https://api.loccle.com`
- `LITELLM_MASTER_KEY=<master-key>` *(hanya di sini!)*
- `LITELLM_PROXY_ADMIN_SECRET=<opsional-header-tambahan-openresty>`
- `DOIT_API_KEY=<pb_test_... / pb_live_...>`
- `DOIT_WEBHOOK_SECRET=<signing-secret-dari-portal-doit>`
- `KEY_ENCRYPTION_SECRET=<32-byte-hex-aes-256-gcm>`
- `FX_RATE_IDR_PER_USD` (mis. `16500`), `MARGIN_RATE` (mis. `0.25` atau `0` jika margin sudah di harga model LiteLLM), `QRIS_MDR_RATE` (mis. `0.007`)
- `MIN_TOPUP_IDR=10000`, `MAX_TOPUP_IDR=5000000`, `TOPUP_STEP_IDR=1000`, `PRESET_TOPUP_IDR=25000,50000,100000,250000`
- `DEFAULT_RPM_LIMIT=60`, `DEFAULT_TPM_LIMIT=200000` (proteksi anti-abuse global untuk semua virtual key)

| Function | Akses | Metode / Trigger | Tanggung Jawab |
| :--- | :--- | :--- | :--- |
| `billing-api` | `users` | HTTP / Execution | Router terautentikasi (validasi `x-appwrite-user-id`): |
| ↳ `GET /status` | `users` | HTTP | Cek `user_wallets`, sinkron `spend` & `max_budget` dari LiteLLM (`GET /key/info?key=...`), hitung sisa saldo (USD & estimasi IDR), kembalikan konfigurasi top-up (`min`, `max`, `presets`, `fx_rate`) + 10 riwayat order terakhir. |
| ↳ `POST /runtime-credentials` | `users` | HTTP | Validasi wallet `active` & sisa saldo > 0; dekripsi `litellm_key_encrypted`; kembalikan `{ base_url: "https://api.loccle.com/v1", api_key, remaining_usd, remaining_idr_est }`. |
| ↳ `POST /rotate-key` | `users` | HTTP | Regenerasi/ganti virtual key di LiteLLM tanpa kehilangan `spend`/`max_budget`, lalu simpan ciphertext baru di `user_wallets`. |
| ↳ `POST /orders/qris` | `users` | HTTP | Validasi `amount_idr` (`min..=max`, kelipatan `step`), hitung `credit_usd`, buat `payment_orders`, panggil `POST https://pay.doit.id/v1/payments` (`rail: "qris"`, `Idempotency-Key`), simpan & kembalikan `order_id`, `qr_content`, `hosted_url`, `expires_at`, `amount_idr`, `credit_usd`. |
| ↳ `POST /orders/:id/regenerate-qr` | `users` | HTTP | Verifikasi kepemilikan order (`order.user_id == userId`) & status `pending`; panggil `POST https://pay.doit.id/v1/payments/{doit_id}/regenerate-qr`; update & kembalikan `qr_content` baru. |
| ↳ `POST /orders/:id/check` | `users` | HTTP | Fallback manual: query `GET https://pay.doit.id/v1/payments/{doit_id}`; jika `paid` dan `credit_applied == false`, jalankan fungsi fulfillment idempoten yang sama dengan webhook. |
| `webhook-doit` | `any` (verifikasi HMAC!) | HTTP Webhook | Menerima `POST` dari Doit.id, validasi signature HMAC-SHA256, catat `webhook_events`, jalankan fulfillment idempoten ke LiteLLM + `user_wallets` + `credit_ledger`. |
| `reconcile-orders` | Cron | Schedule (tiap 10 menit) | Memeriksa order `pending` berumur > 10 menit ke Doit.id API agar transaksi yang webhook-nya sempat gagal tetap terselesaikan atau ditandai `expired`. |

---

## 6. Integrasi & Hardening LiteLLM (`https://api.loccle.com/`)

Berdasarkan hasil pengujian langsung pada `https://api.loccle.com/`:
- `GET /health/readiness` → `{"status":"healthy","db":"connected"}` (PostgreSQL sudah terhubung — syarat wajib *spend tracking* & `max_budget` sudah terpenuhi).
- `LITELLM_MASTER_KEY` valid untuk `/key/list`, `/team/list`, `/v1/models`.
- **Gap saat ini yang harus diselesaikan sebelum produksi:**
  1. `GET /v1/models` masih kosong (`[]`) dan `GET /model/info` mengembalikan error `LLM Model List not loaded in`.
  2. Endpoint admin (`/key/*`, `/team/*`, `/model/*`, `/health/*`) saat ini terbuka di reverse proxy publik.
  3. Cloudflare Browser Integrity Check memblokir sebagian default HTTP User-Agent (HTTP 403 / Error 1010).

### 6.1 Konfigurasi Model & Pricing (`config.yaml` LiteLLM)
- Daftarkan semua model yang ingin disediakan ke `model_list` (Chat, Coding, Vision, dan opsional Image Generation/Edit untuk skill **Generate Image** & **AI Edit**).
- Karena tidak memakai `plans`, **setiap model baru yang ditambahkan ke LiteLLM otomatis langsung muncul** di `GET /v1/models` dan bisa dipakai oleh seluruh pengguna ber-saldo!
- Pastikan setiap model memiliki harga token/gambar akurat di `model_info` (`input_cost_per_token`, `output_cost_per_token`, `cost_per_image` untuk custom model) agar kalkulasi `spend` LiteLLM presisi.
- Aktifkan pengaturan dasar:
  ```yaml
  general_settings:
    master_key: os.environ/LITELLM_MASTER_KEY
    database_url: os.environ/DATABASE_URL
    store_model_in_db: true
  litellm_settings:
    drop_params: true
    request_timeout: 180
  ```

### 6.2 Siklus Hidup Virtual Key (All Models + `max_budget`)
- **Pembuatan pertama kali (`POST /key/generate`):**  
  Dengan **tidak mengisi field `models`** (atau mengisi `"models": ["all-proxy-models"]`), LiteLLM memberikan akses ke **seluruh model** yang dikonfigurasi di proxy:
  ```json
  {
    "user_id": "<appwrite_user_id>",
    "key_alias": "loccle_usr_<appwrite_user_id>",
    "max_budget": 2.50,
    "rpm_limit": 60,
    "tpm_limit": 200000,
    "metadata": {
      "appwrite_user_id": "<appwrite_user_id>"
    }
  }
  ```
- **Top-Up berikutnya (`POST /key/update`):**
  - Ambil nilai `spend` terbaru dari LiteLLM (`GET /key/info?key=...`) lalu hitung `new_max_budget` untuk menghindari kasus *slight overspend* dari request paralel terakhir:
    ```text
    new_max_budget = max(wallet.total_credited_usd, current_litellm_spend) + order.credit_usd
    ```
  - Kirim `POST /key/update` dengan `{ "key": virtual_key, "max_budget": new_max_budget }`.
- **Saat Saldo Habis:**
  - LiteLLM secara otomatis menolak request ketika `spend >= max_budget` (`HTTP 422` / `400` dengan pesan `Budget has been exceeded`).
  - Loccle Desktop mendeteksi error ini dan menampilkan pesan ramah + tombol **Top Up via QRIS**.

### 6.3 Hardening Reverse Proxy (OpenResty) & Cloudflare
1. **Pisahkan Rute Publik vs Admin di OpenResty:**
   - Rute publik (diakses langsung oleh Loccle Desktop): **hanya** `/v1/chat/completions`, `/v1/responses` (jika dipakai), `/v1/models`, `/v1/images/generations`, `/v1/images/edits`.
   - Rute admin (`/key/*`, `/team/*`, `/user/*`, `/model/*`, `/spend/*`, `/health/*`, `/ui/*`): tambahkan proteksi lapis kedua di OpenResty berupa pemeriksaan header rahasia (mis. `X-Loccle-Admin-Proxy: <secret>` yang hanya diketahui Appwrite Functions) atau IP allowlist, sehingga internet publik tidak bisa memanggil atau melakukan brute-force endpoint admin LiteLLM.
2. **Aturan Cloudflare:**
   - Tambahkan Cloudflare WAF Rule / Skip Browser Integrity Check khusus untuk `api.loccle.com/v1/*` (tetap pertahankan rate limiting / DDoS protection), dan pastikan Loccle Desktop selalu mengirim `User-Agent: LoccleDesktop/<version>` yang bersih.

---

## 7. Integrasi Payment Gateway Doit.id (QRIS Only)

### 7.1 Spesifikasi API Doit.id yang Digunakan
- **Base URL:** `https://pay.doit.id` (sama untuk Sandbox & Produksi; lingkungan dibedakan oleh prefix API Key `pb_test_...` vs `pb_live_...`).
- **Autentikasi Request:** `Authorization: Bearer <DOIT_API_KEY>`.
- **Buat Tagihan QRIS (`POST /v1/payments`):**
  - Header wajib: `Content-Type: application/json`, `Idempotency-Key: <order_id>`.
  - Payload:
    ```json
    {
      "amount": 50000,
      "rail": "qris",
      "reference": "LOC-20261218-8F3A2C",
      "expires_in": 3600
    }
    ```
  - Respons utama: `id`, `amount`, `status` (`pending`), `qr_content` (string QRIS EMVCo), `hosted_url`, `expires_at`.
- **Perbarui QR Dinamis (`POST /v1/payments/{id}/regenerate-qr`):**
  - QR dinamis QRIS umumnya aktif ~10 menit; jika QR kedaluwarsa saat invoice 1 jam masih `pending`, endpoint ini menghasilkan `qr_content` baru tanpa membuat order baru.
- **Cek Status (`GET /v1/payments/{id}`):**
  - Dipakai untuk tombol "Cek Status" dan cron rekonsiliasi `reconcile-orders`.

### 7.2 Keamanan Webhook & Edge Cases
1. **Verifikasi Signature HMAC-SHA256:**
   - Ambil raw request body (byte asli sebelum parsing JSON) dan header signature dari Doit.id (`t=<timestamp>,v1=<hex>`).
   - Hitung `HMAC-SHA256(DOIT_WEBHOOK_SECRET, "${t}.${rawBody}")` dan bandingkan dengan `v1` memakai `crypto.timingSafeEqual`.
   - Tolak request bila selisih timestamp `|now - t| > 300` detik (anti-replay) atau signature tidak cocok (balas HTTP `401`).
2. **Idempotensi & Concurrency Lock:**
   - Doit.id melakukan retry webhook (*exponential backoff* hingga 24 jam) jika server lambat/error, dan user juga bisa menekan "Cek Status" bersamaan dengan masuknya webhook.
   - Pastikan logika fulfillment menggunakan guard idempoten (cek `payment_orders.credit_applied` + unique constraint `credit_ledger.order_id` untuk tipe `topup`) agar 1 pembayaran **tidak pernah** mengkreditkan saldo 2 kali.
3. **Penanganan Pembayaran Telat (`bayar_telat`):**
   - Jika user memindai QRIS tepat di detik terakhir sehingga webhook `payment.paid` tiba setelah `payment.expired` dengan flag `bayar_telat`:
   - **Kebijakan disarankan:** Untuk saldo kredit digital, **tetap kreditkan saldo ke `max_budget` user**, ubah status order menjadi `paid` dengan `late_payment: true`, dan catat di `credit_ledger`. Ini mencegah uang user hilang tanpa saldo dan mengurangi beban komplain manual.
4. **Pengujian Sandbox:**
   - Daftar di `doit.id/daftar`, gunakan key `pb_test_...`, daftarkan URL Appwrite Function `webhook-doit`, lalu uji siklus penuh dengan tombol **"Simulasikan lunas"** di dashboard sandbox Doit.id.

---

## 8. Rencana Perubahan di Loccle Desktop (Rust / GPUI)

Berikut pemetaan konkret ke struktur kode yang sudah ada di repositori ini:

### 8.1 Peningkatan Autentikasi (`src/auth.rs` & `src/ui/login.rs`)
Kondisi saat ini:
- `src/auth.rs` sudah menangani OAuth2 loopback (`127.0.0.1`) memakai `APPWRITE_ENDPOINT`, `APPWRITE_PROJECT_ID`, `APPWRITE_OAUTH_PROVIDER`, namun `Session` hanya menyimpan `_id`, `user_name`, `_cookie` (private) dan `Startup` (`src/ui/login.rs`) tidak meneruskannya ke `Desktop::new(...)`.

Perubahan yang diperlukan:
1. **Ekspose data `Session` yang berguna:** simpan `user_id`, `user_name`, `email` (dari `GET /v1/account`), dan `cookie` (bertanda `sensitive`).
2. **Helper JWT & Logout di `src/auth.rs`:**
   - `Session::create_jwt(&self, config: &Config) -> Result<JwtToken, AuthError>` memanggil `POST /v1/account/jwt` (dengan caching ~12 menit di memori agar tidak bolak-balik membuat JWT setiap request).
   - `Session::logout(&self, config: &Config)` memanggil `DELETE /v1/account/sessions/current`.
3. **Teruskan `Option<auth::Session>` & `auth::Config` ke `Desktop`:**
   - Jika user klik **Skip** di `Startup` → `Desktop` menerima `session: None` (Mode Guest).
   - Jika user klik **Login** di `Startup` → `Desktop` menerima `session: Some(session)` dan langsung memuat status saldo secara asinkron di background (tidak memblokir pembukaan workspace).
4. **In-App Login & Logout di `Desktop` (`src/ui.rs`):**
   - User yang memilih **Skip** tetap bisa klik **Login / Top Up Saldo** di sidebar atau menu settings kapan saja untuk memicu `auth::start(...)` dari dalam `Desktop`.
5. **Persistensi Session (Opsional — Fase 2):**
   - Gunakan OS Keyring (`keyring` crate) untuk menyimpan sesi secara aman agar user berbayar tidak perlu login ulang di browser setiap membuka Loccle, sambil tetap menyediakan tombol **Logout**.

### 8.2 Modul Billing Client (`src/billing.rs` — File Baru)
- Komunikasi HTTP (`reqwest` dengan custom `User-Agent: LoccleDesktop/<version>`) ke Appwrite Function `billing-api` menggunakan header `x-appwrite-user-jwt`.
- Tipe data utama:
  - `TopUpConfig` (`min_topup_idr`, `max_topup_idr`, `step_idr`, `preset_amounts_idr`, `fx_rate_idr_per_usd`)
  - `WalletStatus` (`logged_out` | `empty_balance` | `active { remaining_usd, remaining_idr_est, total_credited_usd, spend_usd }`)
  - `QrisOrder` (`order_id`, `amount_idr`, `credit_usd`, `qr_content`, `hosted_url`, `expires_at`, `status`)
  - `ManagedCredentials` (`base_url`, `api_key`, `remaining_usd`, `remaining_idr_est`)
- Fungsi asinkron: `fetch_status`, `fetch_runtime_credentials`, `fetch_available_models` (`GET https://api.loccle.com/v1/models` memakai virtual key), `create_qris_order(amount_idr)`, `regenerate_qr(order_id)`, `check_order_status(order_id)`.

### 8.3 Mode Provider Terpadu (`src/provider.rs` & `src/media.rs`)
Perluas `Provider` di `src/provider.rs` agar mendukung mode terkelola tanpa merusak Guest/BYOK:
- **Mode Provider yang bisa dipilih user:**
  1. **Local Demo** (offline, tanpa login)
  2. **Custom Provider / BYOK** (`.env` atau `Provider settings`, tanpa login)
  3. **Loccle Cloud (Saldo Terkelola)** *(aktif jika sudah login Appwrite & saldo > 0)*:
     - Otomatis mengisi `provider_id = "openai-compatible"`, `base_url = "https://api.loccle.com/v1"`, `api_key = Some(virtual_key)`.
     - Menyediakan **Model Selector** di composer/settings yang memuat daftar model dinamis langsung dari `GET https://api.loccle.com/v1/models`, sehingga pengguna bebas berpindah-pindah antar semua model yang tersedia di LiteLLM.
     - Opsional: otomatis memasok `ImageProvider` (`src/media.rs`) ke `https://api.loccle.com/v1` + virtual key yang sama untuk skill **Generate Image** & **AI Edit** bila model gambar tersedia di LiteLLM.
- **Keamanan Penyimpanan Lokal:**
  - Virtual key dari Loccle Cloud disimpan di memori saja (diambil ulang lewat `POST /runtime-credentials` setelah login), **tidak pernah ditulis ke `workspace.json`**.
- **Handling Error Saldo Habis (`src/runtime.rs` & `src/ui.rs`):**
  - Deteksi respons HTTP `400`/`422` dari LiteLLM yang mengandung `budget_exceeded` / `Budget has been exceeded`.
  - Tampilkan pesan terstruktur di percakapan: *"Saldo Loccle Cloud Anda telah habis. Lakukan top-up via QRIS untuk melanjutkan, atau beralih ke Custom Provider (BYOK)."* disertai tombol langsung **Top Up QRIS**.

### 8.4 Antarmuka Pengguna Wallet & QRIS (`src/ui/billing.rs` — File Baru & `src/ui.rs`)
1. **Sidebar Footer (Akun & Saldo):**
   - **Jika Guest (`session: None`):** Tampilkan tombol ringkas **Masuk / Top Up Saldo** di atas `Provider settings`.
   - **Jika Logged-In (`session: Some`):** Tampilkan nama akun, sisa saldo (estimasi Rp + USD), tombol **Top Up QRIS**, dan aksi **Logout**.
2. **Modal Top-Up QRIS (`src/ui/billing.rs`):**
   - **Langkah 1 — Pilih Nominal:** Tombol nominal cepat (mis. Rp 25.000, Rp 50.000, Rp 100.000, Rp 250.000) + input nominal kustom (validasi min–maks) + preview estimasi kredit USD. Jika user belum login saat membuka modal ini, tampilkan prompt *"Masuk dengan Appwrite terlebih dahulu untuk top-up saldo"* dengan tombol **Login**.
   - **Langkah 2 — Tampil QRIS:**
     - Render `qr_content` menjadi QR code tajam memakai crate `qrcode` + `gpui_kit::img(...)`.
     - Tampilkan nominal `Rp XX.XXX`, countdown masa berlaku, status live (*Menunggu pembayaran...*), tombol **Perbarui QR** (jika QR 10 menit habis), tombol **Cek Status**, dan opsi **Bayar lewat Browser (Appwrite Site / Hosted URL)**.
     - Background task polling `check_order_status` tiap 4 detik (dibatalkan otomatis saat modal ditutup via `CancellationToken`).
   - **Langkah 3 — Sukses:** Tampilkan konfirmasi pembayaran lunas, saldo baru, dan tombol **Gunakan Loccle Cloud Sekarang** (otomatis memuat daftar model dari `/v1/models`).
3. **Update `.env.example` & Build Config:**
   - Hapus `LITELLM_MASTER_KEY` dari `.env` lokal proyek desktop (pindahkan ke Appwrite Functions console / repo backend terpisah).
   - Pastikan `.env.example` hanya berisi variabel client-safe (`APPWRITE_ENDPOINT`, `APPWRITE_PROJECT_ID`, `APPWRITE_OAUTH_PROVIDER`, opsional `LOCCLE_BILLING_URL` / `LOCCLE_BILLING_SITE_URL`, serta variabel BYOK).

---

## 9. Security & Reliability Checklist

- [ ] **Master Key Isolation:** `LITELLM_MASTER_KEY` tidak ada di binary, `.env` rilis, log, atau client Appwrite Site.
- [ ] **Admin Proxy Protection:** Rute admin LiteLLM (`/key/*`, `/team/*`, `/model/*`, `/spend/*`) dibatasi di OpenResty (hanya Appwrite Functions via secret header/allowlist).
- [ ] **Virtual Key Encryption at Rest:** `litellm_key_encrypted` di Appwrite DB dienkripsi AES-256-GCM; collection `user_wallets` tidak bisa dibaca client.
- [ ] **Webhook Authenticity:** `webhook-doit` memverifikasi HMAC-SHA256 atas `<timestamp>.<rawBody>` dengan `timingSafeEqual` + batas waktu replay 5 menit.
- [ ] **Double-Credit Prevention:** Guard `credit_applied` + unique constraint pada `credit_ledger.order_id` + `Idempotency-Key` saat membuat order di Doit.id.
- [ ] **Server-Side Amount Validation:** Validasi ketat integer `MIN_TOPUP_IDR <= amount_idr <= MAX_TOPUP_IDR` dan kelipatan `TOPUP_STEP_IDR` sebelum membuat tagihan ke Doit.id.
- [ ] **Cloudflare Compatibility:** Rule Cloudflare di `api.loccle.com/v1/*` tidak memblokir `LoccleDesktop/<version>` maupun Node.js Appwrite Function.
- [ ] **Guest Privacy Guarantee:** Pengguna mode Guest/Skip tidak mengirim request apa pun ke endpoint billing maupun `api.loccle.com` kecuali mereka login secara eksplisit.
- [ ] **Observability & Audit:** Log terstruktur (tanpa mencetak API key / cookie / JWT) untuk setiap pembuatan order, webhook, dan mutasi `max_budget` LiteLLM.

---

## 10. Roadmap Implementasi Bertahap

| Fase | Ruang Lingkup | Deliverable & Kriteria Selesai (Exit Criteria) |
| :--- | :--- | :--- |
| **Fase 0 · Persiapan Infrastruktur & LiteLLM** | Konfigurasi `model_list` + pricing di LiteLLM (`api.loccle.com`), kunci rute admin OpenResty, aturan Cloudflare WAF/UA, dan siapkan akun sandbox Doit.id (`pb_test_...`). | `GET /v1/models` menampilkan seluruh model produksi; `/key/generate` (tanpa batasan model) & `/v1/chat/completions` berhasil mencatat `spend` akurat di PostgreSQL; request dari `reqwest` tidak terkena Cloudflare 403. |
| **Fase 1 · Backend Appwrite (DB & Functions)** | Buat database `loccle_billing` (4 collection + index + permission), deploy `billing-api`, `webhook-doit`, dan `reconcile-orders` di Appwrite Functions. | Tes end-to-end dengan Doit.id sandbox ("Simulasikan lunas"): order terbuat → webhook HMAC terverifikasi → virtual key LiteLLM otomatis dibuat/di-top-up (`max_budget`) → webhook duplikat tidak menggandakan saldo. |
| **Fase 2 · Auth & Session Upgrade di Desktop** | Refactor `src/auth.rs`, `src/ui/login.rs`, `src/ui.rs`: teruskan `Session` ke `Desktop`, tambah JWT helper, in-app Login/Logout, dan pastikan jalur **Skip (Guest)** tetap utuh. | User bisa Skip lalu login belakangan dari sidebar; bisa logout dan kembali ke mode lokal/BYOK; semua unit test `cargo test` lulus. |
| **Fase 3 · Managed Provider & In-App QRIS** | Tambah `src/billing.rs`, `src/ui/billing.rs`, dukungan mode `Loccle Cloud` di `src/provider.rs` (& opsional `src/media.rs`), crate `qrcode`, modal top-up nominal + render QRIS + polling + pemilih model dinamis dari `/v1/models` + handling `budget_exceeded`. | User login → top-up QRIS → saldo bertambah otomatis → bebas pilih & pakai semua model di `https://api.loccle.com/v1` → saat saldo habis muncul prompt Top Up QRIS; mode BYOK tetap bisa dipilih kapan saja. |
| **Fase 4 · Appwrite Site Billing Portal** | Bangun web portal ringan di Appwrite Sites (`billing.loccle.com`) untuk top-up QRIS via browser (fallback/web), riwayat transaksi, dan bukti bayar. | Tombol "Riwayat / Portal Billing" di Desktop membuka Appwrite Site; top-up dari browser langsung menyinkronkan saldo ke Loccle Desktop. |
| **Fase 5 · Hardening, QA & Go-Live** | Uji skenario edge-case (QR expired + regenerate, `bayar_telat`, webhook timeout + rekonsiliasi, concurrency, rotasi key), pindah `DOIT_API_KEY` ke `pb_live_...`, verifikasi packaging Linux & Windows. | Transaksi QRIS asli (nominal uji coba, mis. Rp 10.000) sukses end-to-end; saldo tercatat presisi; tidak ada secret sensitif di paket distribusi Linux/Windows. |

---

## 11. Strategi Pengujian

1. **Backend & Webhook Tests:**
   - Validasi nominal top-up (di bawah min, di atas max, negatif, desimal, non-kelipatan step → harus ditolak `HTTP 400`).
   - Verifikasi signature valid vs invalid vs timestamp kedaluwarsa.
   - Uji idempotensi: kirim payload `payment.paid` yang sama 3 kali bersamaan → pastikan `max_budget` hanya bertambah 1 kali.
   - Uji `bayar_telat`: kirim `payment.expired` lalu `payment.paid` dengan flag telat → pastikan saldo tetap masuk dan flag `late_payment` tercatat.
   - Uji LiteLLM `max_budget`: buat virtual key dengan `max_budget: 0.001` tanpa pembatasan model, kirim request ke >1 model sampai terkena `budget_exceeded`, lalu top-up dan pastikan semua model kembali bisa dipakai.
2. **Loccle Desktop Tests (`cargo test`):**
   - Mock HTTP server untuk `billing-api` (status, create QRIS, polling `pending` → `paid`, runtime credentials) dan `/v1/models`.
   - Verifikasi mode Guest/Skip sama sekali tidak memerlukan kredensial billing dan tidak mengirim request cloud.
   - Verifikasi switching antara **Loccle Cloud** ↔ **Custom Provider (BYOK)** tidak membocorkan virtual key ke endpoint lain (memperluas test `profile_does_not_transfer_credentials_to_another_endpoint` di `src/provider.rs`).
   - Verifikasi parsing error `budget_exceeded` dari LiteLLM memunculkan CTA Top Up QRIS.

---

## 12. Keputusan Terbuka (Perlu Konfirmasi Sebelum Implementasi)

1. **Prioritas Tampilan QRIS untuk MVP:** Apakah langsung menggunakan **In-App QRIS di Loccle Desktop** (Opsi A/C — sangat cocok untuk top-up saldo cepat) atau mulai dari **Redirect ke Appwrite Site** (Opsi B) terlebih dahulu?
2. **Strategi Margin:** Apakah margin jual ingin ditaruh di **harga model `config.yaml` LiteLLM** (Opsi 1) atau di **rumus konversi IDR → USD saat top-up** (Opsi 2)?
3. **Free Trial Credit:** Apakah user baru yang login Appwrite langsung mendapat saldo percobaan kecil (mis. setara Rp 5.000) atau mulai dari saldo Rp 0 (langsung top-up QRIS)?
4. **Cakupan Model Gambar:** Apakah saldo Loccle Cloud juga akan melayani **Generate Image & AI Edit** lewat `/v1/images/*` di LiteLLM, atau fokus ke model Chat/Coding/Vision dulu?
5. **Struktur Repository Backend:** Apakah Appwrite Functions + Appwrite Site ditaruh di subdirektori repositori ini (mis. `cloud/functions/` & `cloud/site/`) atau di repositori terpisah (mis. `loccle-cloud`)?
