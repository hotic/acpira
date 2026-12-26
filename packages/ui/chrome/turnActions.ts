import { createContext, type ReactNode } from 'react';
import type { AgentId, AgentInfo, AgentTurn, SessionControls } from '@acpira/shared/transcript';

// What the turn action row needs from the shell: the session it belongs to, the control list for resolving the model
// name, and the fork action with the agents it can continue on — absent in hosts that do not wire it (LAB)
export const TurnActionsContext = createContext<{
  sessionId: string; controls: SessionControls;
  fork?: (turnIndex: number, agent: AgentId, branch?: boolean) => void; agents?: AgentInfo[]; agentId?: AgentId;
  // True when the active session is already a sub-branch: fork picks an agent directly to stay a peer under the same root
  inBranch?: boolean;
  start?: (turn: AgentTurn, turnIndex: number, reply: string) => ReactNode;
  copyLink?: (turnIndex: number) => string | undefined;
  share?: (turnIndex: number, messageEl: HTMLElement) => void;
} | undefined>(undefined);
