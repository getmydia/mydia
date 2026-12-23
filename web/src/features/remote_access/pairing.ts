import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { createContext, useContext } from "react";
import type { components } from "../../api/schema";
import { statusQuery } from "./queries";

type Status = components["schemas"]["StatusView"];

/** Opens the shell's pairing dialog. The shell owns it, so it outlives the page or drawer it was opened from. */
export const PairingContext = createContext<() => void>(() => undefined);

export const useOpenPairing = () => useContext(PairingContext);

/** Whether a player can pair now: remote access on, the p2p host running and its relay connected. */
export const pairingAvailable = (status: Status | undefined) =>
  !!status?.remote_access_enabled && status.enabled && status.relay_connected;

/**
 * Starts pairing from any page: opens the dialog, or goes to `/devices`, which
 * says why pairing is unavailable. The status is read on click, so the shell
 * does not poll it on every page.
 */
export function useStartPairing() {
  const queryClient = useQueryClient();
  const navigate = useNavigate();
  const open = useOpenPairing();
  return useMutation({
    mutationFn: () => queryClient.fetchQuery({ ...statusQuery, staleTime: 0 }),
    onSuccess: (status) => (pairingAvailable(status) ? open() : navigate({ to: "/devices" })),
    onError: () => navigate({ to: "/devices" }),
  });
}
