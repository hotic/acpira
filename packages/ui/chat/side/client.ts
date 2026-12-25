import type { HostMsg, SideChatOp, WebviewMsg } from '@acpira/shared/protocol';
import { applySessionPatch } from '@acpira/shared/sessionPatch';
import type { SessionView } from '@acpira/shared/transcript';
import { writeMainComposer } from '../useComposerDraft';

export interface SideView {
  key: string;
  layout: string;
  parent: string;
  id?: string;
  quote?: string;
  view?: SessionView;
  error?: string;
  focus: number;
  jump?: number;
}

// Each window has its own patch base. Never put a child into the page's active-session cache.
export class SideChatClient {
  constructor(readonly post: (m: WebviewMsg) => void) {}
  private items: SideView[] = [];
  private listeners = new Set<() => void>();
  private serial = 0;
  snapshot = () => this.items;
  subscribe = (cb: () => void) => {
    this.listeners.add(cb);
    return () => { this.listeners.delete(cb); };
  };
  private publish(items: SideView[]) {
    this.items = items;
    this.listeners.forEach(cb => cb());
  }
  private send(item: SideView, op: SideChatOp) {
    this.post({ type: 'sideChat', requestId: item.key, sessionId: item.parent, op });
  }
  create(parent: string, agent: string, quote?: string) {
    const key = crypto.randomUUID();
    const item = { parent, key, layout: key, quote, focus: ++this.serial };
    this.publish([...this.items, item]);
    this.send(item, { action: 'create', agent, blank: !quote });
  }
  open(parent: string, id: string, jump?: number) {
    const existing = this.items.find(i => i.parent === parent && i.id === id);
    if (existing) {
      this.publish(this.items.map(i => i === existing ? { ...i, focus: ++this.serial, jump } : i));
      return;
    }
    const item = { parent, id, layout: id, key: crypto.randomUUID(), jump, focus: ++this.serial };
    this.publish([...this.items, item]);
    this.send(item, { action: 'open', id });
  }
  close(item: SideView) {
    this.publish(this.items.filter(i => i.key !== item.key));
    this.send(item, { action: 'close' });
  }
  handoff(item: SideView, turnIndex: number, text: string) {
    if (item.id) this.send(item, { action: 'handoff', id: item.id, turnIndex, text });
  }
  receive(m: Extract<HostMsg, { type: 'sideChat' }>) {
    const item = this.items.find(i => i.key === m.requestId);
    if (!item) return;
    const view = m.session ?? (m.patch ? applySessionPatch(item.view, m.patch) : item.view);
    if (!view && m.patch) {
      // Re-attach on a missing base. Keep the initial quote and the jump target.
      const fresh = { ...item, id: item.id ?? m.patch.id, key: crypto.randomUUID() };
      this.publish(this.items.map(i => i === item ? fresh : i));
      this.send(item, { action: 'close' });
      this.send(fresh, { action: 'open', id: fresh.id });
      return;
    }
    if (view && item.id && view.id !== item.id) return this.close(item);
    if (view && item.quote) {
      writeMainComposer('', false, view.id, [{ kind: 'quote', text: item.quote }]);
    }
    this.publish(this.items.map(i => i === item ? { ...i, view, id: view?.id ?? i.id, error: m.error,
      quote: view ? undefined : i.quote } : i));
  }
}
