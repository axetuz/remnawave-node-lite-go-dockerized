 
# Remnawave node light (go) dockerized

All credits to https://github.com/ike-sh/remnawave-node-lite-go

[ 🇬🇧 ] Although the author mentions that the node should be run without using Docker, for convenient and quick deployment, monitoring, and collecting statistics, I had to place the node in a container.  
This container is an implementation of the idea I mentioned above.
### How to run it?
1) Clone this repository
```shell
git clone https://github.com/axetuz/remnawave-node-lite-go-dockerized
```
2) Create a `secret.key` file with the Node secret from remnawave
```shell
echo "SECRET_KEY" > secret.key
```
3) Change the port in the docker-compose.yml file if you want to use a different port
4) Build the container
```
docker compose build --no-cache && docker compose up -d && docker compose logs -f remnawave-node-lite
```
To update the node, simply rebuild the container and restart it; the image will pull the latest version of the node fork and run it again
```
docker compose build && docker compose down && docker compose up -d
```

---

[ 🇷🇺 ] Хоть автор и упоминает, что ноду нужно запускать без использования Docker, для удобного и быстрого развертования, контроля и сбора статистики я был вынужден поместить ноду в контейнер  
Этот контейнер - реализация вышесказанного мной идеи

### Как запустить?
1) Клонируйте этот репозиторий
```shell
git clone https://github.com/axetuz/remnawave-node-lite-go-dockerized
```
2) Создайте secret.key с секретом ноды из remnawave
```shell
echo "SECRET_KEY" > secret.key
```
3) Измените порт в файле docker-compose.yml, если хотите использовать другой порт
4) Сбилдите контейнер
```
docker compose build --no-cache && docker compose up -d && docker compose logs -f remnawave-node-lite
```
Для обновления ноды просто сбилдите контейнер заново и переподнимите его, имадж заново спуллит актуальную версию форка ноды и запустит её заново
```
docker compose build && docker compose down && docker compose up -d
```
