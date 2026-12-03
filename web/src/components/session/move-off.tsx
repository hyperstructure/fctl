// Moving a session off its runner, to another that would run it: for a runner that went quiet, or
// sleeps but for a moment now and then, which the session would wait for otherwise
// (`POST /sessions/{id}/move`).

import { useMutation } from "@tanstack/react-query";
import { Route } from "lucide-react";
import { Button } from "@/components/ui/button";
import { toast } from "@/components/ui/feedback";
import type * as G from "@/gen";
import { api } from "@/lib/api";
import { patchSession, queryClient } from "@/lib/queries";
import type { Stall } from "@/lib/stall";

/** Statuses in which a session runs on a runner, which people may move it off: stopping too, which may not get done. */
export const ON_RUNNER = new Set<G.SessionStatus>([
  "provisioning",
  "preparing",
  "running",
  "idle",
  "paused",
  "stopping",
]);

/** Moves session `id` off its runner. */
export function useMoveOff(id: string) {
  return useMutation({
    mutationFn: () => api.moveOff(id),
    onSuccess: (s) => {
      patchSession(queryClient, s);
      toast(s.runner ? "Moving to another runner" : "It starts on another runner");
    },
    onError: (e) => toast(e.message, "error"),
  });
}

/** What moving it off a runner whose work doesn't come through keeps: only what that runner said last. */
export function moveOffWords(stall: Stall): string {
  if (stall.kind === "paused")
    return `${stall.runner ? `Runner ${stall.runner}` : "Its runner"} stops it first, then it starts again on another runner.`;
  return `It starts again on another runner from its branch, with a new conversation: what it hasn't pushed stays on ${stall.runner ? `runner ${stall.runner}` : "its runner"}.`;
}

/** The stall notice's way out: moves the session to another runner, rather than wait for this one. */
export function MoveOff({ sessionId, stall }: { sessionId: string; stall: Stall }) {
  const move = useMoveOff(sessionId);
  return (
    <div className="mt-2.5 flex flex-col items-start gap-1.5">
      <Button
        size="sm"
        icon={<Route className="size-3.5" />}
        loading={move.isPending}
        onClick={() => move.mutate()}
      >
        Move to another runner
      </Button>
      <p className="text-[12px] text-ink-4">{moveOffWords(stall)}</p>
    </div>
  );
}
