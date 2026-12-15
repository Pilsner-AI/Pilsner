{{- define "pilsner.name" -}}
{{- .Release.Name | trunc 47 | trimSuffix "-" -}}
{{- end -}}
{{- define "pilsner.labels" -}}
app.kubernetes.io/name: pilsner
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}
{{- define "pilsner.selector" -}}
app.kubernetes.io/name: pilsner
app.kubernetes.io/instance: {{ .root.Release.Name }}
app.kubernetes.io/component: {{ .component }}
{{- end -}}
{{- define "pilsner.security" -}}
allowPrivilegeEscalation: false
readOnlyRootFilesystem: true
runAsNonRoot: true
runAsUser: 10001
runAsGroup: 10001
capabilities:
  drop: [ALL]
seccompProfile:
  type: RuntimeDefault
{{- end -}}
{{- define "pilsner.claim" -}}
{{- default .name .persistence.existingClaim -}}
{{- end -}}
