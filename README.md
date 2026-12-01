 
# Remnawave node light (go) dockerized

All credits to https://github.com/ike-sh/remnawave-node-lite-go

[ 🇬🇧 ] Although the author mentions that the node should be run without using Docker, for convenient and quick deployment, monitoring, and collecting statistics, I had to place the node in a container.  
This container is an implementation of the idea I mentioned above.

### How it works
Two containers:
* **GitHub Actions** ([build-node.yml](.github/workflows/build-node.yml)) — every 5 minutes checks the upstream repository; on a new commit it builds a stripped, UPX‑compressed `remnanode-lite` (~4 MiB instead of ~17 MiB) for amd64 and arm64 plus the ASN database and replaces them in the rolling releases `build-release` (latest upstream tag) and `build-main` (upstream `main`).
* **`remnago-updater`** (Rust, ~18 MB image) — downloads the ready build for its architecture, verifies sha256 and that the binary starts, and puts it into the shared volume `remnago-bin`. It can also build locally (`UPDATER_TARGET=full`, `BUILD_SOURCE=build`).
* **`remnawave-node-lite`** — a small runtime image (rw-core/Xray, geoip/geosite, geocheck, nftables) without a Go toolchain. It runs the binary from the volume and restarts it automatically when the updater publishes a new build.

### How to run it?
1) Clone this repository
```shell
git clone https://github.com/axetuz/remnawave-node-lite-go-dockerized
```
2) Create a `secret.key` file with the Node secret from remnawave
```shell
echo "SECRET_KEY" > secret.key
```
3) Create `.env` and set the port (and other options if needed)
```shell
cp .env.example .env
```
4) Build and start (the node starts as soon as the updater has downloaded the binary)
```
docker compose build --no-cache && docker compose up -d && docker compose logs -f
```

### Updates
| `.env` | Behaviour when a new version appears |
| --- | --- |
| `AUTO_UPDATE=true` | the updater installs it and the node restarts automatically |
| `AUTO_UPDATE=false` (default) | a notification in the updater logs and in the GUI |

Force an update right now:
```shell
docker compose exec remnago-updater remnago-updater --update
```
Other flags: `--GUI` (terminal interface), `--check` (check only), `--health`.  
By default the latest release tag is tracked (`UPDATE_CHANNEL=release`); set `UPDATE_CHANNEL=main` to follow the branch.

To update rw-core / geo files / the updater itself, rebuild the images: `docker compose build && docker compose up -d`.

### GUI (in the terminal, works over SSH)
```shell
docker compose exec remnago-updater remnago-updater --GUI
```
Shows the installed and the latest version, where it comes from, an update banner, the live log. Keys: `c` check, `u` update, `↑↓ PgUp PgDn End` scroll the log, `q` quit (the Russian layout works too). The GUI talks to the running updater; if it isn't running (`docker compose run --rm remnago-updater --GUI`) it works standalone.

### Ready builds (GitHub Actions)
The workflow runs on schedule and can be started manually (Actions → *Build node binary* → *Run workflow*, `force` rebuilds even without upstream changes). It needs no secrets: `GITHUB_TOKEN` publishes the releases. Each release contains `remnanode-lite_linux_amd64`, `remnanode-lite_linux_arm64`, `asn-prefixes.bin`, `SHA256SUMS` and `manifest.json` (uploaded last).  
In a fork set `RELEASES_URL=https://github.com/<you>/<fork>/releases/download` in `.env`. Note: GitHub pauses scheduled workflows in repositories without activity for 60 days — re-enable it in the Actions tab.

### Hysteria2 certificates
Set in `.env` the host directory with certificates; it is mounted read-only into the node container:
```env
HY2_CERTS_PATH=/etc/letsencrypt
HY2_CERTS_TARGET=/etc/letsencrypt
```
For Let's Encrypt mount the whole `/etc/letsencrypt` (files in `live/` are symlinks to `archive/`). In the panel use the container paths, e.g. `/etc/letsencrypt/live/<domain>/fullchain.pem` and `privkey.pem`. If unset, nothing is mounted (an empty `./certs` is used).

---

[ 🇷🇺 ] Хоть автор и упоминает, что ноду нужно запускать без использования Docker, для удобного и быстрого развертования, контроля и сбора статистики я был вынужден поместить ноду в контейнер  
Этот контейнер - реализация вышесказанного мной идеи

### Как это устроено
Два контейнера:
* **GitHub Actions** ([build-node.yml](.github/workflows/build-node.yml)) — каждые 5 минут проверяет upstream-репозиторий; при новом коммите собирает урезанный и сжатый UPX `remnanode-lite` (~4 МиБ вместо ~17 МиБ) для amd64 и arm64 и ASN-базу и заменяет их в «плавающих» релизах `build-release` (последний тег upstream) и `build-main` (ветка `main`).
* **`remnago-updater`** (Rust, образ ~18 МБ) — скачивает готовую сборку под свою архитектуру, проверяет sha256 и что бинарь запускается, и кладёт его в общий volume `remnago-bin`. Умеет и собирать локально (`UPDATER_TARGET=full`, `BUILD_SOURCE=build`).
* **`remnawave-node-lite`** — маленький runtime-образ (rw-core/Xray, geoip/geosite, geocheck, nftables) без Go-тулчейна. Запускает бинарь из volume и сам перезапускает его, когда апдейтер публикует новую сборку.

### Как запустить?
1) Клонируйте этот репозиторий
```shell
git clone https://github.com/axetuz/remnawave-node-lite-go-dockerized
```
2) Создайте secret.key с секретом ноды из remnawave
```shell
echo "SECRET_KEY" > secret.key
```
3) Создайте `.env` и укажите порт (и другие опции при необходимости)
```shell
cp .env.example .env
```
4) Сбилдите и запустите (нода стартует, как только апдейтер скачает бинарь)
```
docker compose build --no-cache && docker compose up -d && docker compose logs -f
```

### Обновления
| `.env` | Что происходит при выходе новой версии |
| --- | --- |
| `AUTO_UPDATE=true` | апдейтер устанавливает её, нода перезапускается автоматически |
| `AUTO_UPDATE=false` (по умолчанию) | уведомление в логах апдейтера и в GUI |

Принудительное обновление прямо сейчас:
```shell
docker compose exec remnago-updater remnago-updater --update
```
Другие флаги: `--GUI` (интерфейс в терминале), `--check` (только проверить), `--health`.  
По умолчанию отслеживается последний релизный тег (`UPDATE_CHANNEL=release`); `UPDATE_CHANNEL=main` — следить за веткой.

Чтобы обновить rw-core / геофайлы / сам апдейтер — пересоберите образы: `docker compose build && docker compose up -d`.

### GUI (в терминале, работает по SSH)
```shell
docker compose exec remnago-updater remnago-updater --GUI
```
Показывает установленную и последнюю версию, источник, баннер об обновлении и живой лог. Клавиши: `c` — проверить, `u` — обновить, `↑↓ PgUp PgDn End` — прокрутка лога, `q` — выход (работает и в русской раскладке). GUI подключается к запущенному апдейтеру; если он не запущен (`docker compose run --rm remnago-updater --GUI`), работает автономно.

### Готовые сборки (GitHub Actions)
Workflow запускается по расписанию и вручную (Actions → *Build node binary* → *Run workflow*; `force` — пересобрать без изменений в upstream). Секреты не нужны: релизы публикуются через `GITHUB_TOKEN`. В каждом релизе: `remnanode-lite_linux_amd64`, `remnanode-lite_linux_arm64`, `asn-prefixes.bin`, `SHA256SUMS` и `manifest.json` (загружается последним).  
В форке укажите в `.env` `RELEASES_URL=https://github.com/<вы>/<форк>/releases/download`. Важно: GitHub приостанавливает scheduled-workflow в репозиториях без активности 60 дней — включите его снова во вкладке Actions.

### Сертификаты Hysteria2
Укажите в `.env` каталог с сертификатами на хосте — он монтируется в контейнер ноды только для чтения:
```env
HY2_CERTS_PATH=/etc/letsencrypt
HY2_CERTS_TARGET=/etc/letsencrypt
```
Для Let's Encrypt монтируйте весь `/etc/letsencrypt` (файлы в `live/` — симлинки на `archive/`). В панели указывайте пути внутри контейнера, например `/etc/letsencrypt/live/<домен>/fullchain.pem` и `privkey.pem`. Если переменные не заданы — ничего не монтируется (используется пустая `./certs`).
