{{/* Pass each role's settings as TOML and retain the order of the boot peers and CLI arguments. */}}
{{- define "taraxa-node.initData" -}}
{{- $chart := .chart -}}
{{- $config := $chart.Values.config -}}
{{- $network := toString $config.network -}}
{{- $settings := default $config.nodeConfig (index $config .role).nodeConfig -}}
{{- if kindIs "map" $settings -}}
  {{- $settings = toToml $settings -}}
{{- end -}}
{{- $peers := list -}}
{{- if not (has $network (list "841" "842" "843")) -}}
  {{- $name := include "taraxa-boot-node.fullname" $chart -}}
  {{- range $index, $id := $config.bootnode.addresses -}}
    {{- $host := printf "%s-%v.%s.%s" $name $index $name $chart.Release.Namespace -}}
    {{- if $chart.Values.bootnode.loadBalancer.enabled -}}
      {{- $host = index $chart.Values.bootnode.loadBalancer.addresses $index -}}
    {{- end -}}
    {{- $peers = append $peers (printf "%s:10002/%s" $host $id) -}}
  {{- end -}}
{{- end -}}
{{- $explorer := "" -}}
{{- if $chart.Values.explorer.enabled -}}
  {{- $explorer = printf "http://%s-explorer/api" $chart.Release.Name -}}
{{- end -}}
{{- $validators := list -}}
{{- range $index, $_ := $config.consensusnode.keys -}}
  {{- $validators = append $validators (toString $index) -}}
{{- end -}}
{{- $options := dict "validators" $validators "role" .role "network" $network "settings" $settings "peers" $peers "extraArgs" $config.extraArgs "explorer" $explorer "multiwallets" (and (eq .role "consensusnode") $chart.Values.consensusnode.multiwallets.enabled) -}}
genconfig.py: |-
  {{- $chart.Files.Get "files/node_init.py" | nindent 2 }}
entrypoint.sh: |-
  #!/bin/sh
  exec python3 /bin/genconfig.py <<'CHART_OPTIONS'
  {{- $options | toPrettyJson | nindent 2 }}
  CHART_OPTIONS
{{- end -}}
