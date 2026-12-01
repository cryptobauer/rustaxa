#!/bin/bash

TARAXA_PERSISTENT_PATH=${TARAXA_PERSISTENT_PATH:-/root/.taraxa}
daemon=rustaxad
if [[ "${TARAXA_IMAGE_RUSTAXA_ENABLE:-ON}" == OFF ]]; then
  daemon=taraxad
fi
flags=()
if [[ -n "$HOSTNAME" ]]; then
  index=${HOSTNAME##*-}
  ip_name="ADVERTISED_IP_$index"
  port_name="ADVERTISED_PORT_$index"
  advertised_ip=${!ip_name}
  if [[ "$advertised_ip" == auto ]]; then
    advertised_ip=$(curl -fsS icanhazip.com) || exit 1
  fi
  if [[ -n "$advertised_ip" ]]; then
    flags+=(--public-ip "$advertised_ip")
  fi
  if [[ -n "${!port_name}" ]]; then
    flags+=(--port "${!port_name}")
  fi
fi

run_daemon() {
  local child received=0 before status word command_value=0
  if [[ "$1" == rustaxad ]]; then
    for word in "$@"; do
      if (( command_value )); then
        case "$word" in
          node|config) command_value=0 ;;
          *) exec "$@" ;;
        esac
      else
        case "$word" in
          --node-secret|--node-secret=*|--vrf-secret|--vrf-secret=*|--help|--version)
            exec "$@"
            ;;
          --command) command_value=1 ;;
          --command=node|--command=config) ;;
          --command=*) exec "$@" ;;
        esac
      fi
    done
  fi
  trap '((++received)); if [[ -n "$child" ]]; then kill -TERM "$child" 2>/dev/null || true; fi' INT TERM
  "$@" &
  child=$!
  if (( received )); then kill -TERM "$child" 2>/dev/null || true; fi
  while true; do
    before=$received
    wait "$child"
    status=$?
    if (( status < 128 || before == received )); then break; fi
  done
  trap - INT TERM
  return "$status"
}

case "$1" in
  taraxa-bootnode|"$daemon")
    run_daemon "$1" "${flags[@]}" "${@:2}"
    ;;
  single|join)
    config_path=${TARAXA_CONF_PATH:-}
    if [[ -z "$config_path" && "${TARAXA_IMAGE_RUSTAXA_ENABLE:-ON}" == OFF ]]; then
      config_path=/root/.taraxa/conf_taraxa.json
    fi
    if [[ -n "$config_path" ]]; then
      flags+=(--config "$config_path")
    fi
    if [[ "$1" == join ]]; then
      flags+=(--chain-id "${2:?join requires a chain ID}")
    fi
    run_daemon "$daemon" "${flags[@]}"
    ;;
  exec)
    exec "${@:2}"
    ;;
  *)
    echo "Choose taraxa-bootnode, $daemon, single, join CHAIN_ID, or exec COMMAND." >&2
    exit 1
    ;;
esac
status=$?

if [[ "${TARAXA_COPY_COREDUMPS:-true}" == true ]]; then
  find / -maxdepth 1 -type f -name '*core*' -exec cp -v '{}' "$TARAXA_PERSISTENT_PATH" \;
fi
if [[ "${TARAXA_SLEEP_DIAGNOSE:-false}" == true ]]; then
  echo "Sleeping for diagnosis."
  while true; do sleep 300; done
fi
exit "$status"
