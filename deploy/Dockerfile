# Mokura 服務端映像。同時支援 PostgreSQL 與內嵌 SQLite（不需額外執行期套件）。
# 在儲存庫根目錄執行：docker build -f deploy/Dockerfile -t mokura .

FROM node:24-slim AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
COPY crates/mokura-server/openapi.json ../crates/mokura-server/openapi.json
RUN npm run build

FROM rust:1-slim-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends build-essential git
WORKDIR /src
COPY . .
COPY --from=web /src/web/dist web/dist
# 桌面版不在服務端建置
RUN sed -i '/"crates\/mokura-desktop",/d' Cargo.toml \
    && cargo build --release -p mokura-server -p mokura-cli

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends git openssh-client ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --create-home mokura \
    && mkdir -p /data /etc/mokura && chown mokura /data
COPY --from=build /src/target/release/mokura-server /src/target/release/mokura /usr/local/bin/
USER mokura
VOLUME /data
EXPOSE 8787
ENTRYPOINT ["mokura-server", "--config", "/etc/mokura/mokura.toml"]
