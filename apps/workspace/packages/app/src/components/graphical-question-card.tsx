import { useCallback, useLayoutEffect, useMemo, useState, useSyncExternalStore } from "react";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import type { DaemonClient } from "@getpaseo/client/internal/daemon-client";
import type { AgentPermissionResponse } from "@getpaseo/protocol/agent-types";
import type { PendingPermission } from "@/types/shared";
import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { QuestionFormCard } from "./question-form-card";
import type { QuestionFormQuestion } from "./question-form-card-core";

interface CardProps {
  client: DaemonClient | null;
  permission: PendingPermission;
}

export function GraphicalQuestionCard({ client, permission }: CardProps) {
  const { t } = useTranslation();
  const subscribe = useCallback(
    (listener: () => void) => client?.subscribeConnectionStatus(listener) ?? (() => {}),
    [client],
  );
  const read = useCallback(() => client?.getConnectionState() ?? null, [client]);
  const connection = useSyncExternalStore(subscribe, read, read);
  const serverInfo = client?.getLastServerInfoMessage();
  const scope = useMemo(
    () => ({ active: false, busy: false }),
    [client, connection, serverInfo, permission.agentId, permission.request.id],
  );
  const [state, setState] = useState<{
    scope: typeof scope;
    questions?: QuestionFormQuestion[];
    status: "loading" | "viewing" | "load-error" | "responding" | "response-error" | "settled";
  } | null>(null);
  useLayoutEffect(() => {
    scope.active = true;
    setState(null);
    return () => {
      scope.active = false;
    };
  }, [scope]);

  const current = state?.scope === scope ? state : null;
  const available =
    connection?.status === "connected" && serverInfo?.features?.pilsnerGraphicalQuestions === true;
  const isCurrent = () =>
    scope.active &&
    available &&
    client?.getConnectionState() === connection &&
    client?.getLastServerInfoMessage() === serverInfo;

  async function inspect() {
    if (!client || !isCurrent() || scope.busy) return;
    scope.busy = true;
    setState({ scope, status: "loading" });
    try {
      const reply = await client.inspectPermissionQuestions(
        permission.agentId,
        permission.request.id,
      );
      if (!isCurrent()) return;
      if (reply.length === 0) {
        setState({ scope, status: "load-error" });
        return;
      }
      setState({
        scope,
        status: "viewing",
        questions: reply.map(({ header, question, choices, multiple }) => ({
          header,
          question,
          options: choices.map((label) => ({ label })),
          multiSelect: multiple,
          allowOther: false,
          allowEmpty: false,
        })),
      });
    } catch {
      if (isCurrent()) setState({ scope, status: "load-error" });
    } finally {
      scope.busy = false;
    }
  }

  async function respond(response: AgentPermissionResponse) {
    if (!client || !isCurrent() || scope.busy) return;
    if (response.behavior === "allow" && !current?.questions) return;
    scope.busy = true;
    const questions = current?.questions;
    setState({ scope, status: "responding", questions });
    try {
      await client.respondToPermissionAndWait(
        permission.agentId,
        permission.request.id,
        response,
        15000,
      );
      if (isCurrent()) setState({ scope, status: "settled" });
    } catch {
      if (isCurrent()) setState({ scope, status: "response-error", questions });
    } finally {
      scope.busy = false;
    }
  }

  if (current?.status === "settled") return null;
  if (available && current?.questions) {
    return (
      <QuestionFormCard
        permission={permission}
        inspectedQuestions={current.questions}
        onRespond={(response) => void respond(response)}
        isResponding={current.status === "responding"}
        responseError={
          current.status === "response-error" ? t("message.question.responseFailed") : null
        }
      />
    );
  }

  const loading = current?.status === "loading";
  const responding = current?.status === "responding";
  return (
    <View style={styles.card}>
      {available ? (
        <View style={styles.actions}>
          <Button size="sm" onPress={() => void inspect()} disabled={responding}>
            {t("message.question.viewQuestions")}
          </Button>
          <Button
            size="sm"
            variant="outline"
            onPress={() => void respond({ behavior: "deny" })}
            disabled={loading || responding}
          >
            {t("common.actions.dismiss")}
          </Button>
        </View>
      ) : (
        <Text style={styles.message}>{t("message.question.questionsUnavailable")}</Text>
      )}
      {loading ? (
        <Text style={styles.message} accessibilityLiveRegion="polite">
          {t("message.question.loadingQuestions")}
        </Text>
      ) : null}
      {current?.status === "load-error" ? (
        <Alert variant="error" description={t("message.question.loadQuestionsFailed")} size="sm" />
      ) : null}
      {current?.status === "response-error" ? (
        <Alert variant="error" description={t("message.question.responseFailed")} size="sm" />
      ) : null}
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  card: {
    padding: theme.spacing[3],
    gap: theme.spacing[2],
    borderWidth: 1,
    borderColor: theme.colors.border,
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface1,
  },
  actions: {
    flexDirection: "row",
    flexWrap: "wrap",
    gap: theme.spacing[2],
  },
  message: {
    color: theme.colors.foregroundMuted,
  },
}));
