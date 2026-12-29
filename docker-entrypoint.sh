#!/bin/sh
# 容器入口：
#   1) 默认（EMBED_REDIS=1）拉起内置 Redis（127.0.0.1:6379）；
#   2) 拉起内置 Nginx（对外 :8000，反代到内部 Rust :8080）；
#   3) 拉起 Rust 应用（默认 FFS_BIND=127.0.0.1:8080）并转发退出信号。
# 如需使用外部 Redis：设置 EMBED_REDIS=0 并设置 REDIS_URL=redis://host:6379/0。
set -e

mkdir -p /app/data/cache

if [ "${EMBED_REDIS:-1}" = "1" ]; then
  if ! redis-cli -h 127.0.0.1 -p 6379 ping >/dev/null 2>&1; then
    echo "[entrypoint] starting embedded redis-server on 127.0.0.1:6379"
    redis-server --daemonize yes \
      --bind 127.0.0.1 \
      --port 6379 \
      --dir /app/data/cache \
      --dbfilename dump.rdb \
      --save "" \
      --appendonly no \
      --maxmemory 128mb \
      --maxmemory-policy allkeys-lru \
      --logfile /app/data/cache/redis.log
    i=0
    while [ "$i" -lt 25 ]; do
      if redis-cli -h 127.0.0.1 -p 6379 ping >/dev/null 2>&1; then
        break
      fi
      i=$((i + 1))
      sleep 0.2
    done
  else
    echo "[entrypoint] redis already running on 127.0.0.1:6379"
  fi
fi

echo "[entrypoint] starting nginx on :8000 -> 127.0.0.1:8080"
nginx -g 'daemon off;' &
NGINX_PID=$!

echo "[entrypoint] starting app: $*"
"$@" &
APP_PID=$!

cleanup() {
  trap - TERM INT
  kill -TERM "$APP_PID" "$NGINX_PID" 2>/dev/null || true
  wait "$APP_PID" 2>/dev/null || true
  wait "$NGINX_PID" 2>/dev/null || true
  exit 0
}
trap cleanup TERM INT

# 任一进程退出即结束容器，避免半死不活。
while kill -0 "$APP_PID" 2>/dev/null && kill -0 "$NGINX_PID" 2>/dev/null; do
  sleep 1
done

RC=0
if ! kill -0 "$APP_PID" 2>/dev/null; then
  wait "$APP_PID" || RC=$?
else
  wait "$NGINX_PID" || RC=$?
fi
kill -TERM "$APP_PID" "$NGINX_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true
wait "$NGINX_PID" 2>/dev/null || true
exit "$RC"
