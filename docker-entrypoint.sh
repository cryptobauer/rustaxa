#!/bin/bash

TARAXA_PERSISTENT_PATH=${TARAXA_PERSISTENT_PATH:-/root/.taraxa}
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

case "$1" in
  taraxa-bootnode|taraxad)
    "$1" "${flags[@]}" "${@:2}"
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
    taraxad "${flags[@]}"
    ;;
  exec)
    exec "${@:2}"
    ;;
  *)
    echo "Choose taraxa-bootnode, taraxad, single, join CHAIN_ID, or exec COMMAND." >&2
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
