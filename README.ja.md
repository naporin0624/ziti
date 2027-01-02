# ziti

[English README](README.md)

[songrec](https://github.com/marin-m/SongRec) で認識した「いま流れている曲」を、OSC メッセージとして任意の宛先へ転送する小さな Rust 製 CLI です。

```
system audio (VB-Cable 等)
        │
        ▼
   songrec recognize / listen  (-j JSON)
        │   track.subtitle = artist, track.title = title
        ▼
   ziti  ──(OSC string)──▶  udp://host:port  /cannelloni/search
```

デフォルトでは `"アーティスト - 曲名"` を OSC string 1 引数として `udp://127.0.0.1:9100` の
アドレス `/cannelloni/search` へ送ります。宛先・アドレス・文字列フォーマットはすべて引数で変更できます。

## 仕組み

外部の `songrec` バイナリを子プロセスとして起動し、その `-j`（コンパクトな 1 行 JSON）出力を
パースして曲情報を取り出します。songrec をライブラリとしてリンクする方式は、`soup3`(libsoup) など
重いネイティブ依存を巻き込むため採用していません。サブプロセス方式なので依存が軽く、songrec 本体は
GPL ですが、バイナリを呼び出すだけのこの CLI には GPL は伝播しません。

songrec 自身のログ出力（stderr に出る `INFO …` 行）は抑制しているので、表示されるのは `ziti` の
出力だけです。

## 必要なもの

- Rust ツールチェイン（edition 2021 / rustc 1.70+）
- `songrec` バイナリが PATH 上にあること

```sh
# 例: macOS で FFmpeg 機能付き・GUI なしでインストール
cargo install songrec --no-default-features --features ffmpeg
```

Windows の場合は [Windows で使う](#windows-で使う) を参照してください。

### songrec のパッチ

songrec 0.7.4 は、ステレオの入力をモノラルにするとき左チャンネルだけを使います。そのため、
音を流しているアプリが右チャンネルにしか出力していないと、songrec は入力を無音として扱います。
エラーは出ず、ziti からは何も認識されないように見えます。

`patches/songrec-0.7.4-downmix.patch` は、左右を平均してからモノラルにするパッチです。
左右に同じ音がある入力や普通のステレオ、1ch のマイクでもそのまま動きます。

```sh
curl -sL https://static.crates.io/crates/songrec/songrec-0.7.4.crate | tar xz
cd songrec-0.7.4
patch -p1 < <ziti のチェックアウト>/patches/songrec-0.7.4-downmix.patch
cargo install --locked --path . --no-default-features --features ffmpeg
```

- このパッチは songrec 0.7.4 用です。
- `cargo install songrec` を実行し直すと、パッチなしの版で上書きされます。
- [Docker](#docker推奨) のイメージは、ビルドのときにこのパッチを自動で当てます。

## ビルド

```sh
# 依存取得 + デバッグビルド（実行ファイル: target/debug/ziti）
cargo build

# 最適化したリリースビルド（実行ファイル: target/release/ziti）
cargo build --release

# ビルドせず直接実行（引数は -- の後ろに渡す）
cargo run -- --list
cargo run --release -- --watch -d "<デバイス名>"
```

ビルドした実行ファイルはそのままコピーして配置できます。

```sh
cp target/release/ziti /usr/local/bin/   # 任意の PATH へ
```

## インストール

`cargo install` で PATH 上に直接インストールすることもできます。

```sh
cargo install --path .       # ~/.cargo/bin/ziti に配置
# またはローカル実行
cargo run -- --help
```

## Windows で使う

`ziti` 自体は純粋な Rust なので任意の Windows 用 Rust ツールチェインでビルドできますが、
`songrec` は CLI のみのビルドでも GNOME 系のネイティブライブラリ（glib, libsoup3, gettext）に
依存しており、ビルド済み Windows バイナリも配布されていません。手段は 2 つあります。
Docker コンテナですべて動かす方法（推奨 — songrec の本来のプラットフォームである Linux 上で
そのままビルドできます）と、MSYS2 でネイティブビルドする方法です。

### Docker（推奨）

音声は WSLg の PulseAudio ブリッジ経由でコンテナに入り、OSC はただの UDP として
コンテナから出ていきます。コード変更も MSYS2 も不要です。

前提条件:

- Docker — WSL2 バックエンドの Docker Desktop、または WSL2 ディストリビューション内に
  インストールした Docker Engine。
- Windows ホスト側の [VB-CABLE](https://vb-audio.com/Cable/)。ループバックはホストの
  仕事のままで、コンテナは WSLg が転送してきた音を読むだけです。

Windows 側のオーディオ設定（設定 > システム > サウンド）:

- 既定の**再生**デバイス → 「CABLE Input」。再生した音がすべてケーブルに流れます。
- 既定の**録音**デバイス → 「CABLE Output」。WSLg の RDPSource は既定の録音デバイスを
  キャプチャして Linux 側に公開します。

```
Windows audio (既定の再生デバイス)
        │
        ▼
   VB-CABLE  (CABLE Input → CABLE Output, 既定の録音デバイス)
        │
        ▼
   WSLg PulseAudio  (/mnt/wslg/PulseServer)
        │   volume mount + PULSE_SERVER
        ▼
   container:  songrec ──▶ ziti
        │
        ▼  (UDP OSC)
   host.docker.internal (Windows ホスト)  /  LAN 上の任意のホスト
```

使い方（WSL2 ディストリビューション内のリポジトリチェックアウトから）:

```sh
# イメージをビルドし、コンテナから見えるオーディオデバイスを一覧
docker compose run --rm ziti --list

# 常駐監視して Windows ホスト上のプログラムへ OSC を送信
docker compose run --rm ziti --watch --osc-host host.docker.internal

# または compose.yaml の `command:` のコメントを外して
docker compose up
```

Windows ホスト上の受信側へ届けるには `--osc-host host.docker.internal` を指定します。
LAN 上の別ホストへは `--osc-host <ip>` でそのまま届きます。その他のフラグ・設定ファイル・
対話モードはすべて同じです。songrec が Pulse ソースを自動選択しない場合は
`-d alsa:pulse` を付けてください。

注意点:

- `/mnt/wslg` のマウントは Microsoft 公式の WSLg コンテナサンプルに沿ったもので、
  WSL2 ディストリビューション内で動かす Docker Engine で最も確実に動作します。
  Docker Desktop 自身の VM からはディストリビューションの `/mnt/wslg` が見えない
  場合があります。
- オーディオ経路は実際の Windows マシンではまだ検証していません。
- イメージのビルドは linux/arm64 でのみスモークテスト済みです。

### MSYS2 でネイティブビルド

MSYS2 の UCRT64 環境は SongRec 本家の公式 Windows 手順で、songrec に必要なネイティブ
ライブラリがすべて揃います。

1. [MSYS2](https://www.msys2.org/) をインストールし、**UCRT64** シェルを開きます。

2. ビルドに必要な依存をインストールします（本家 SongRec の UCRT64 リストから
   GUI 専用パッケージを除いたもの）。

   ```sh
   pacman -S mingw-w64-ucrt-x86_64-rust mingw-w64-ucrt-x86_64-gcc \
             mingw-w64-ucrt-x86_64-pkgconf mingw-w64-ucrt-x86_64-glib2 \
             mingw-w64-ucrt-x86_64-libsoup3 mingw-w64-ucrt-x86_64-gettext-runtime \
             mingw-w64-ucrt-x86_64-openssl mingw-w64-ucrt-x86_64-ffmpeg
   ```

3. songrec をインストールします（CLI のみ・GUI なし）。片方のチャンネルにしか音がない入力を使うときは、
   [songrec のパッチ](#songrec-のパッチ) を当てた版を入れてください。

   ```sh
   cargo install songrec --no-default-features --features ffmpeg
   ```

4. ziti のチェックアウトディレクトリから、同じシェルで ziti をインストールします。

   ```sh
   cargo install --path .
   ```

5. オーディオループバックを設定します。[VB-CABLE](https://vb-audio.com/Cable/) を
   インストールし、Windows の既定の再生デバイスを「CABLE Input」に設定（設定 > システム >
   サウンド）した上で、デバイス一覧から「CABLE Output」のエントリを `-d` に渡します。

   ```sh
   ziti --list
   ziti --watch -d "<--list に表示された CABLE Output デバイス>"
   ```

   サウンドドライバが「ステレオ ミキサー (Stereo Mix)」を提供している場合は、VB-CABLE の
   代わりに使えます。Windows のデバイス名は WASAPI 由来のため、macOS の `coreaudio:...`
   形式とは見た目が異なります。必ず `--list` の出力から選んでください。

フラグ・設定ファイル・対話モードはすべて macOS/Linux と同じように動作します。なお、この手順は
SongRec 本家の公式 MSYS2 手順に沿ったものですが、実際の Windows マシンではまだ検証していません。

## 使い方

```sh
# 利用可能なオーディオデバイス一覧を表示して終了
ziti --list

# 単発: 1 曲認識して OSC を送ったら終了（曲が見つからなければ非 0 終了）
ziti -d "<デバイス名/UID>"

# 対話メニュー（端末で引数なしで起動）
ziti

# 常駐: 新しい曲を認識するたびに送信（同じ曲は 60 秒以内には再送しない）。Ctrl-C で停止
ziti --watch -d "<デバイス名/UID>"

# 送信せず、送信予定の内容だけ表示
ziti --dry-run

# OSC 宛先・アドレス・フォーマットを変更
ziti --osc-host 192.168.1.10 --osc-port 9000 \
     --osc-address /myapp/nowplaying \
     --format "{title} / {artist}"
```

デバイス名は `--list` の出力から選びます（macOS + VB-Cable の例:
`coreaudio:com.vbaudio.vbcable:XXXXXXXX-...`）。UID はマシンや再インストールで変わるため、
固定値を控えるより `--list` で都度確認するのが確実です。

設定ファイル `$XDG_CONFIG_HOME/ziti/config.toml`（`XDG_CONFIG_HOME` が未設定なら macOS でも
`~/.config/ziti/config.toml`）を使うのは対話メニューだけです。対話メニューは端末で `ziti` を
引数なしで起動したときに開き、保存済みの設定から始めて、実行を選んだときに設定を保存します。
引数を 1 つでも付けたとき、または標準入力が端末でないときは、設定ファイルを読みも書きもせず、
すべての設定をフラグとその既定値から決めます。たとえば曲内オフセットの float は、設定ファイルで
off にしていても、`--no-osc-offset` を付けない限り送ります。

## オプション

| 引数 | 既定値 | 説明 |
|------|--------|------|
| `-l, --list` | — | オーディオデバイス一覧を表示して終了 |
| `-V, --version` | — | バージョンを表示して終了 |
| `-d, --device <NAME>` | システム既定 | 使用する音声デバイス（songrec の `-d` に渡す） |
| `--watch` | off | 常駐監視。新しい曲を認識するたびに送信（同じ曲は 60 秒に 1 回まで） |
| `-i, --interval <SEC>` | 10 | Shazam へのリクエスト間隔（songrec の `-i`） |
| `--format <TMPL>` | `{artist} - {title}` | 送信文字列テンプレート（`{artist}` `{title}` `{offset}` を置換） |
| `--osc-host <HOST>` | 127.0.0.1 | OSC 送信先ホスト |
| `--osc-port <PORT>` | 9100 | OSC 送信先ポート |
| `--osc-address <ADDR>` | /cannelloni/search | OSC アドレスパターン |
| `--osc-offset-address <ADDR>` | /ziti/offset | 曲内オフセット float の OSC アドレスパターン |
| `--no-osc-offset` | off | 曲内オフセット float を送信しない |
| `--dry-run` | off | OSC を送信せず内容のみ表示 |
| `--sync` | off | 録音した音を照合してデッキの再生位置に追従する（下記）。`--watch` と同時に指定できる |
| `--sync-device <NAME>` | システム既定の入力 | `--sync` の入力デバイス（cpal のデバイス名） |
| `--deck-listen-port <PORT>` | 9101 | Cannelloni がデッキの動画を知らせる UDP ポート |
| `--deck-listen-host <ADDR>` | 127.0.0.1 | デッキの知らせを受け取るアドレス（別のマシンから受け取るときは `0.0.0.0`） |
| `--sync-window <SEC>` | 6 | 毎回照合する直近の音の長さ（0 < 値 ≤ 30） |
| `--sync-interval <SEC>` | 2 | 照合の間隔（> 0） |

## デッキの位置への追従 (`--sync`)

`--sync` は DJ の音を録音し続け、`--sync-interval` 秒ごとに直近 `--sync-window` 秒を、
Cannelloni の各デッキの YouTube 動画の音と照合します。そして各デッキが動画のどこを
どの速さで再生しているかを送ります。`--watch` と同時に使えます（曲の検索は別スレッドで動き、
どちらかが失敗するとエラーを表示して非 0 で終了します）。`--watch` を付けずに `--sync` だけを
指定すると同期だけが動き、曲の検索は送りません。

必要なもの: `yt-dlp` と `ffmpeg` が PATH にあること。Linux でビルドするときは
`libasound2-dev` も必要です。

YouTube が yt-dlp に "Sign in to confirm you're not a bot" と返すことがあります。
このとき `ziti` は `sync: could not load audio for <videoId>: …` に yt-dlp のエラーを続けて表示します。
`ziti` は yt-dlp を `--ignore-config` なしで呼ぶので、yt-dlp は自身の設定ファイルを読みます。
`~/.config/yt-dlp/config` に `--cookies-from-browser chrome`（または `firefox`、`safari` など
使っているブラウザの名前）を 1 行で書くと、ブラウザの YouTube の cookie を送ります。

Docker イメージではまだ `--sync` を使えません。イメージに `yt-dlp` と `ffmpeg` が入っておらず、
compose の設定はデッキのポートを公開していません。コンテナ内での `--sync` の録音も未検証です。
ネイティブで動かしてください。

デッキの知らせは、既定では同じマシンからだけ受け取ります（`--deck-listen-host 127.0.0.1`）。
別のマシンの Cannelloni から受け取るときは `--deck-listen-host 0.0.0.0` を指定します。
このとき LAN 上のどのホストも、動画 ID を送るだけで `ziti` に YouTube の音声を取得させられる
ことに注意してください。

| 向き | アドレス | 引数 |
|------|----------|------|
| Cannelloni → ziti (UDP 9101) | `/cannelloni/deck` | `string preset`, `string videoId` |
| ziti → Cannelloni (既定 127.0.0.1:9100) | `/cannelloni/sync` | `string preset`, `float pos`（動画内の秒）, `float rate`, `float score` |

位置は、続けて 2 回以上 (遅い・速い再生では 3〜4 回) の照合が一致してから送り始め、
その後は予測に沿うものだけを採ります。予測から外れた照合が続けて 2 回以上
(遅い・速い再生では 3〜4 回) 互いに一致したときは、飛んだものとして取り直します。
再生速度は 0.25〜4.0 倍の範囲を探します。確実に追従できるのは 3 倍程度までで、
4 倍ではロックできないことがあります。
とても遅い（0.5 倍未満）または速い（2 倍超）再生では一致を多めに確かめるため、ロックまでに数秒長くかかります。試験では位置の誤差は、通常の速さの付近で ±0.02 秒程度、
0.25〜3 倍で ±0.1 秒程度でした。曲の構成を保ったリミックスには追従し、
構成を変えた bootleg には追従しません。

動作中は、デッキの状態が変わったときだけ 1 行を表示します。たとえば
`P1: fetching "<videoId>"`、`P1: reference ready`、`P1: searching`（最初の照合。ロックには少なくとも
2 回の一致が要ります）、`P1: searching (no match)`（次の照合でも一致しない）、`P1: locked ×1.25`、
`P1: lost`（ロック中のデッキが 3 回続けて照合で確かめられなかった）です。
音声を取得できなかったデッキは `P1: reference failed (retrying)` と表示し、
デッキに動画が載っている間は 60 秒ごとに取得をやり直します。
動画 ID の形式が正しくないデッキの知らせは無視します。

yt-dlp で取得した音声は照合にだけ使い、キャッシュに残すのは抽出した特徴量だけです
（保存先は OS のキャッシュディレクトリ配下）。

`--watch` は新しい曲を認識した時点で検索を送ります。ただし同じ曲は 60 秒以内には再送しないため、
間に一瞬だけ別の曲と誤認識しても（A, X, A）A をもう一度送ることはありません。

## 出力

認識と送信を 2 行のログで表示します。成功/失敗は色だけでなく記号（♪ ✓ ✗ →）でも示すため、
`NO_COLOR` 指定時やパイプ経由でも情報が失われません。

```
[12:30:34] ♪ recognized
           Mirin Sheeno - Harmony (88.6s)
   → ✓ OSC udp://127.0.0.1:9100 /cannelloni/search
   → ✓ OSC udp://127.0.0.1:9100 /ziti/offset 88.6
```

`(88.6s)` の表記と `/ziti/offset` の行は、Shazam が曲内位置を返したときだけ表示されます。
`--dry-run` のときは各送信行が `→ (dry-run) would send …` になります（offset の行には
送信するはずだった値が表示されます）。

## 追加の OSC シグナル

曲名の string に加えて、別アドレス（既定 `/ziti/offset`、`--osc-offset-address` で変更可）で
float メッセージを 1 つ送ります。

| アドレス | 型 | 内容 |
|---------|----|------|
| `/ziti/offset`（既定） | float | 認識した断片が曲のどの位置（秒）にあるか。Shazam が返した場合、曲名送信の直後に送ります。負の値（解析窓が曲頭より前に始まった場合）は `0.0` に丸めます |

`--dry-run` のときは送信せず値を表示します。`--no-osc-offset` で float 送信自体を
無効化できます（`(88.6s)` の表示と `--format` の `{offset}` には影響しません）。

## 挙動メモ

- `--osc-address` へ送る OSC メッセージは **string 型の引数 1 個**（整形済みの曲名）だけです。
  オフセットは上記の `--osc-offset-address` のアドレスへ float として別メッセージで送ります。
- `--watch` では送信に失敗しても警告を出して監視を継続します（単発モードは失敗で非 0 終了）。
- 60 秒以内の再送を止める判定は「整形後の文字列」で行うため、`--format` を変えると判定単位も変わります。
- `--format` の `{offset}` は曲内位置（秒、小数 1 桁。例 `88.6`）に置換されます。Shazam が
  位置を返さなかった場合は空文字列になります。再送の判定は整形後の文字列で行うため、
  `{offset}` を含むフォーマットでは同じ文字列になることがほとんどなく、戻ってきた曲も止めずに送ります。
- songrec 自身の stderr ログは抑制され、表示されるのは `ziti` の出力だけです。

## 開発

```sh
cargo test                                   # 全テスト
cargo fmt --all -- --check                   # フォーマット確認
cargo clippy --all-targets -- -D warnings    # lint
```

git hook は [rusty-hook](https://github.com/swellaby/rusty-hook) で担保しています
（`.rusty-hook.toml`）。pre-commit で `fmt --check` + `clippy -D warnings`、pre-push で
`cargo test` が自動実行されます。

### `--sync` を実機で確かめる (macOS)

`tests/sync_device.rs` は `#[ignore]` のテストです。ffmpeg で program ファイルを
ループバック装置 (VB-Cable など) に流し、その装置を録音する同期ループを 1 デッキで
30 秒動かして、送った位置と program 自身の時計を並べて表示します。

1. ループバック出力の番号を調べる:
   `ffmpeg -f lavfi -i anullsrc -t 0.1 -f audiotoolbox -list_devices true -`
2. 装置の現在のサンプルレートで program ファイルを作る (audiotoolbox は変換しない)。
   例: 曲の 30 秒目から、ピッチフェーダーのように 1.06 倍にする:
   `ffmpeg -ss 30 -t 45 -i song.wav -af "asetrate=48000*1.06,aresample=44100" -ac 2 program.wav`
3. 実行する (ターミナルにマイクの許可が要る):

```sh
ZITI_SYNC_PROGRAM=program.wav ZITI_SYNC_VIDEO_ID=<videoId> \
ZITI_SYNC_PROGRAM_START=30 ZITI_SYNC_PROGRAM_RATE=1.06 \
ZITI_SYNC_OUTPUT_INDEX=<index> ZITI_SYNC_DEVICE=VB-Cable \
cargo test --release --test sync_device -- --ignored --nocapture
```

`err` は平均から 100 分の数秒以内に収まるはずです。平均そのものには ffmpeg の
再生開始の遅れが含まれるので 0 にはなりません。

設計と実装計画は `docs/superpowers/` 配下にあります。

## ライセンス

このリポジトリのコードは利用者の方針に従ってください。なお `songrec` 本体は GPL-3.0+ ですが、
本 CLI は songrec を外部バイナリとして呼び出すのみで、ソースを取り込んでいません。
