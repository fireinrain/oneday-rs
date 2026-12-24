#!/bin/sh
# 容器入口：默认（EMBED_REDIS=1）在容器内拉起一个 Redis 实例（127.0.0.1:6379），
# 然后 exec 应用进程。如需使用外部 Redis，设置 EMBED_REDIS=0 并通过 REDIS_URL 指定地址。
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

exec "$@"
