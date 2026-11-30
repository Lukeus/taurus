import type { AllowedRule, Scope } from "../../lib/api";
import { Problem } from "../Problem";
import { Intro } from "../Drawer";

const SCOPE_LABEL: Record<Scope, string> = {
  global: "every workspace",
  workspace: "this workspace",
};

/**
 * The Permissions tab: every approval marked "always", each one revocable.
 *
 * The rules are the drawer's, read once when it opens; `onRevoke` writes the
 * revocation and reads them again, so what is listed is what the next call
 * will be checked against.
 */
export function PermissionsTab({
  rules,
  error,
  onRevoke,
}: {
  /** Null while they're read, and when they couldn't be. */
  rules: AllowedRule[] | null;
  /** Why the last revoke did not take, under the list it was made from. */
  error: string | null;
  onRevoke: (allowed: AllowedRule) => void;
}) {
  return (
    <>
      <Intro>
        Approvals you marked “always”. Revoking one puts the next such
        call back in front of you.
      </Intro>
      {rules === null ? (
        !error && <p className="drawer-loading">Reading…</p>
      ) : rules.length === 0 ? (
        <p className="drawer-empty">
          Nothing has been granted permanently yet.
        </p>
      ) : (
        <ul className="card-list">
          {rules.map((allowed) => (
            <li key={`${allowed.scope}:${allowed.rule}`} className="card">
              <div className="card-body">
                <div className="card-row">
                  <span className="card-title font-mono rule-name text-13 min-w-0 wrap-anywhere">
                    {allowed.rule}
                  </span>
                  <span
                    className={`tag${allowed.scope === "workspace" ? " project" : ""}`}
                  >
                    {SCOPE_LABEL[allowed.scope]}
                  </span>
                  <div className="spacer" />
                  <button className="danger" onClick={() => onRevoke(allowed)}>
                    Revoke
                  </button>
                </div>
              </div>
            </li>
          ))}
        </ul>
      )}
      {error && <Problem>{error}</Problem>}
    </>
  );
}
