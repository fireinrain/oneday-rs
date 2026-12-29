# syntax=docker/dockerfile:1

# ---- 阶段1: 构建前端（产物随后在 Rust 构建阶段内嵌进二进制）----
FROM node:20-alpine AS web
WORKDIR /web
COPY web/vite-app/package.json web/vite-app/package-lock.json ./
RUN --mount=type=cache,target=/root/.npm \
    npm ci --no-audit --no-fund
COPY web/vite-app/ ./
RUN npm run build:only

# ---- 阶段2: 构建 Rust 后端（build.rs 把 web/vite-app/dist 打包进二进制）----
FROM rust:1-alpine AS backend
ENV CARGO_NET_RETRY=10
RUN apk add --no-cache build-base perl cmake
WORKDIR /src
# 先复制依赖清单与 build.rs 以复用依赖层缓存（此时无前端 dist，build.rs 生成空表）
COPY Cargo.toml Cargo.lock build.rs ./
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    mkdir -p src \
    && printf 'fn main() {}\n' > src/main.rs \
    && printf '\n' > src/lib.rs \
    && cargo build --release --locked \
    && rm -rf src
COPY src ./src
COPY migrations ./migrations
COPY config.toml ./config.toml
COPY migration/audit/openapi.json ./migration/audit/openapi.json
COPY --from=web /web/dist ./web/vite-app/dist
# 重新构建真实二进制（依赖层已缓存；touch build.rs 确保重新内嵌前端 dist）
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    touch build.rs src/main.rs src/lib.rs && cargo build --release --locked \
    && strip /src/target/release/oneday-rs 2>/dev/null || true

# ---- 阶段3: 精简 Alpine 运行时（内置 Redis + Nginx 反向代理到内部 Rust）----
FROM alpine:3.20
WORKDIR /app
RUN apk add --no-cache ca-certificates tzdata redis nginx \
    && rm -rf /var/cache/apk/* /usr/share/nginx/html /etc/nginx/http.d
COPY --from=backend /src/target/release/oneday-rs /usr/local/bin/oneday-rs
COPY --from=backend /src/config.toml /app/config.toml
COPY nginx.conf /etc/nginx/nginx.conf
COPY docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
RUN chmod +x /usr/local/bin/docker-entrypoint.sh \
    && mkdir -p /app/data /app/stock-report /app/data/cache

# Nginx 对外监听 8000，反代到容器内 Rust 127.0.0.1:8080；前端仍内嵌在 Rust 二进制中，
# 由 [web].enabled / WEB_ENABLED 控制是否启用（false = 纯 API 模式）。
ENV TZ=Asia/Shanghai \
    FFS_BASE_DIR=/app \
    FFS_BIND=127.0.0.1:8080 \
    STOCK_DATA_DIR=/app/data \
    STOCK_REPORT_DIR=/app/stock-report \
    THS_SESSION_DIR=/app/data/thsdk \
    EMBED_REDIS=1 \
    WEB_ENABLED=true \
    RUST_LOG=info,tower_http=warn,sqlx=warn

EXPOSE 8000
HEALTHCHECK --interval=300s --timeout=5s --retries=3 --start-period=20s \
    CMD wget -q -O - http://127.0.0.1:8000/api/health >/dev/null || exit 1

ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
CMD ["oneday-rs"]
