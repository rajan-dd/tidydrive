/** A Windows share's state as the app shows it (src/shares/mod.rs Share::shown_state): its
 *  tone and its one plain sentence (MUST j, M2). Kept apart from the page so it is tested. */

export type ShareState =
  | "connected"
  | "not-reachable"
  | "wrong-password"
  | "too-old"
  | "refused"
  | "stopped"
  | "connecting"
  | "busy"
  | "disconnected"
  | "not-connected";

export function shareTone(state: string): "ok" | "warn" | "bad" | "grey" {
  if (state === "connected") return "ok";
  if (state === "stopped" || state === "not-reachable") return "warn";
  if (state === "wrong-password" || state === "too-old" || state === "refused") return "bad";
  return "grey";
}

/** What a share's state means, in one plain sentence. */
export function shareWhy(s: { state: string; name: string }, owner: boolean): string {
  switch (s.state) {
    case "connected":
      return "TidyDrive can look and copy from it, but never changes it.";
    case "stopped":
      return `${s.name} stopped answering, so TidyDrive closed it. Nothing was changed there. ${owner ? "Connect it again when the computer is back." : "The owner can connect it again when the computer is back."}`;
    case "connecting":
      return "Connecting… this can take up to a minute.";
    case "not-reachable":
      return "The computer is not answering. Check that it is on and on the home network.";
    case "wrong-password":
      return "The computer did not take the share name, the user name or the password. Forget the share and add it again.";
    case "too-old":
      return "This computer only offers an old, unsafe kind of sharing, so TidyDrive will not connect to it.";
    case "refused":
      return `${s.name} refused the kind of connection TidyDrive uses. ${owner ? "Check that file sharing is on and SMB 3 is allowed, then connect it again." : "The owner can check that file sharing is on and SMB 3 is allowed there."} TidyDrive does not try again on its own.`;
    case "disconnected":
      return owner ? "Disconnected. Connect it to look at it again." : "Disconnected. The owner can connect it again.";
    default:
      return "Not connected now.";
  }
}

/** States where the owner is also shown what the server said (the helper's message). */
export function showsServerWords(state: string): boolean {
  return state === "not-connected" || state === "error" || state === "refused";
}
