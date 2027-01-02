#!/usr/bin/env bash
set -euo pipefail

# ─── Konfigurasi (bisa di-override via env) ───
MODEL_PATH="${MODEL_PATH:-/root/project/spiderweb/spiderweb-qwen2.5-0.5b.Q8_0.gguf}"
LLM_HOST="${LLM_HOST:-127.0.0.1}"
LLM_PORT="${LLM_PORT:-8080}"
LLM_CTX="${LLM_CTX:-2048}"
LLM_THREADS="${LLM_THREADS:-4}"
LLM_PARALLEL="${LLM_PARALLEL:-2}"
LLM_LOG="${LLM_LOG:-/tmp/llama-server.log}"
LLM_PID_FILE="${LLM_PID_FILE:-/tmp/llama-server.pid}"

APP_BIN="${APP_BIN:-/root/project/spiderweb/target/release/spiderweb-osint}"
APP_LOG="${APP_LOG:-/tmp/spiderweb.log}"
APP_PID_FILE="${APP_PID_FILE:-/tmp/spiderweb.pid}"
APP_BIND="${APP_BIND:-127.0.0.1:3000}"
APP_SLM_URL="${APP_SLM_URL:-http://${LLM_HOST}:${LLM_PORT}}"

MODE="${1:-llm}"   # llm | app | all | stop | status | logs

# ─── Helper ───
is_running() {
  [[ -f "$1" ]] && kill -0 "$(cat "$1")" 2>/dev/null
}

wait_health() {
  local url="$1"
  local name="$2"
  local tries="${3:-30}"
  echo -n "Menunggu $name siap"
  for ((i=1; i<=tries; i++)); do
    if curl -fsS "$url" >/dev/null 2>&1; then
      echo " ✅"
      return 0
    fi
    echo -n "."
    sleep 1
  done
  echo " ❌ (timeout)"
  return 1
}

start_llm() {
  if is_running "$LLM_PID_FILE"; then
    echo "llama-server sudah jalan (PID $(cat "$LLM_PID_FILE"))"
    return 0
  fi
  if [[ ! -f "$MODEL_PATH" ]]; then
    echo "ERROR: model tidak ditemukan di $MODEL_PATH"
    exit 1
  fi
  if ! command -v llama-server >/dev/null 2>&1; then
    echo "ERROR: llama-server tidak ada di PATH"
    exit 1
  fi

  echo "Menyalakan llama-server..."
  echo "  model: $MODEL_PATH"
  echo "  bind : http://${LLM_HOST}:${LLM_PORT}"
  echo "  ctx  : $LLM_CTX | threads: $LLM_THREADS | parallel: $LLM_PARALLEL"
  echo "  log  : $LLM_LOG"

  nohup llama-server \
    -m "$MODEL_PATH" \
    --host "$LLM_HOST" \
    --port "$LLM_PORT" \
    --ctx-size "$LLM_CTX" \
    --threads "$LLM_THREADS" \
    --parallel "$LLM_PARALLEL" \
    --temp 0.0 \
    >"$LLM_LOG" 2>&1 &
  echo $! >"$LLM_PID_FILE"

  if ! wait_health "http://${LLM_HOST}:${LLM_PORT}/health" "llama-server" 60; then
    echo "Gagal start. Cek log: tail -f $LLM_LOG"
    exit 1
  fi
}

start_app() {
  if is_running "$APP_PID_FILE"; then
    echo "spiderweb-osint sudah jalan (PID $(cat "$APP_PID_FILE"))"
    return 0
  fi
  if [[ ! -x "$APP_BIN" ]]; then
    echo "ERROR: binary tidak ditemukan / tidak executable: $APP_BIN"
    echo "Jalankan: cargo build --release"
    exit 1
  fi

  echo "Menyalakan spiderweb-osint..."
  echo "  bind : $APP_BIND"
  echo "  slm  : $APP_SLM_URL"
  echo "  log  : $APP_LOG"

  SPIDERWEB_BIND_ADDR="$APP_BIND" \
  SPIDERWEB_SLM_BASE_URL="$APP_SLM_URL" \
  nohup "$APP_BIN" >"$APP_LOG" 2>&1 &
  echo $! >"$APP_PID_FILE"

  wait_health "http://${APP_BIND}/api/health" "spiderweb" 30 || true
}

stop_all() {
  for name_pid in "spiderweb:$APP_PID_FILE" "llama-server:$LLM_PID_FILE"; do
    local name="${name_pid%%:*}"
    local pf="${name_pid##*:}"
    if is_running "$pf"; then
      echo "Menghentikan $name (PID $(cat "$pf"))..."
      kill "$(cat "$pf")" 2>/dev/null || true
      sleep 1
      kill -9 "$(cat "$pf")" 2>/dev/null || true
    fi
    rm -f "$pf"
  done
  echo "Selesai."
}

status_all() {
  if is_running "$LLM_PID_FILE"; then
    echo "llama-server : RUNNING (PID $(cat "$LLM_PID_FILE"))"
    curl -fsS "http://${LLM_HOST}:${LLM_PORT}/health" && echo
  else
    echo "llama-server : STOPPED"
  fi

  if is_running "$APP_PID_FILE"; then
    echo "spiderweb    : RUNNING (PID $(cat "$APP_PID_FILE"))"
    curl -fsS "http://${APP_BIND}/api/health" && echo
  else
    echo "spiderweb    : STOPPED"
  fi
}

case "$MODE" in
  llm)
    start_llm
    ;;
  app)
    start_app
    ;;
  all)
    start_llm
    start_app
    ;;
  stop)
    stop_all
    ;;
  status)
    status_all
    ;;
  logs)
    echo "=== llama-server ($LLM_LOG) ==="
    tail -n 50 "$LLM_LOG" 2>/dev/null || echo "(belum ada log)"
    echo
    echo "=== spiderweb ($APP_LOG) ==="
    tail -n 50 "$APP_LOG" 2>/dev/null || echo "(belum ada log)"
    ;;
  *)
    echo "Usage: $0 {llm|app|all|stop|status|logs}"
    exit 1
    ;;
esac