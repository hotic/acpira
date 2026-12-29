import { util } from '@kit.ArkTS';
import { handoffDraft, handoffParent, parseSessionLink, replyLink, SessionLink } from '../logic/SessionLinks';
import { PastedText } from '../logic/Composing';
import { Attachment, earlierTurns, SessionSummary, SessionView, SettingsView } from '../wire/Wire';
import { HandoffOp, WebviewMsg } from '../wire/EngineClient';
import { ComposerState } from './ComposerState';
import { ChatActions } from './ChatActions';
import { remoteAlias } from './SessionLogic';
import { t } from './L10n';

interface BranchHost {
  readonly view: SessionView | undefined;
  readonly settings: SettingsView;
  readonly live: boolean;
  readonly synced: boolean;
  readonly composer: ComposerState;
  readonly chat: ChatActions;
  summary(id: string): SessionSummary | undefined;
  open(id: string): void;
  post(message: WebviewMsg): void;
  toast: string | undefined;
}

interface PendingQuote {
  parent: string;
  index: number;
  text: string;
}

/** A standalone branch shares the chat page and keeps a separate composer draft. */
@ObservedV2
export class Branches {
  private readonly host: BranchHost;
  private quote: PendingQuote | undefined = undefined;
  @Trace pending: WebviewMsg | undefined = undefined;
  @Trace target: SessionLink | undefined = undefined;
  private timeout: number = -1;

  constructor(host: BranchHost) {
    this.host = host;
  }

  openLink(url: string): boolean {
    const link = parseSessionLink(url);
    if (link === undefined) return false;
    if (!this.host.live && this.host.summary(link.id) === undefined) {
      this.host.toast = t('mobile.link.missing');
      return true;
    }
    this.target = link.turn === undefined ? undefined : link;
    if (this.host.view?.id !== link.id) this.host.open(link.id);
    return true;
  }

  link(index: number): string {
    const view = this.host.view;
    return view === undefined ? '' : replyLink(view, index);
  }

  canFork(index: number): boolean {
    const view = this.host.view;
    const at = index - earlierTurns(view);
    if (view === undefined || view.turns[at]?.role !== 'agent' || (view.running && at === view.turns.length - 1)) return false;
    const session = this.host.summary(view.id);
    return this.host.chat.supportsForkBranch() &&
      (session?.sideChatOf === undefined || this.host.summary(session.sideChatOf) === undefined) &&
      (session?.branchOf === undefined || this.host.summary(session.branchOf) === undefined);
  }

  prepareFork(parent: string, index?: number, text?: string): void {
    this.quote = index !== undefined && text !== undefined ? { parent: parent, index: index, text: text } : undefined;
  }

  accepts(view: SessionView): boolean {
    const pick = this.quote;
    return pick === undefined || (view.forkedFrom?.sessionId === pick.parent && view.forkedFrom.turnIndex === pick.index);
  }

  opened(view: SessionView): void {
    if (this.accepts(view) && this.quote !== undefined) this.host.composer.quote(this.quote.text);
    this.quote = undefined;
    this.host.toast = t('mobile.forked');
  }

  parent(index: number): string | undefined {
    const view = this.host.view;
    return view === undefined ? undefined : handoffParent(view, index, (id: string) => this.host.summary(id));
  }

  direct(index: number): boolean {
    const view = this.host.view;
    if (view === undefined || !this.host.live || !this.host.synced || this.host.settings.sideHandoffMode !== 'send') return false;
    const child = this.host.summary(view.id);
    const parent = this.host.summary(this.parent(index) ?? '');
    if (child === undefined || parent === undefined) return false;
    if (child.remoteRun !== true) return parent.remoteRun !== true && view.remoteAuth === undefined;
    const alias = remoteAlias(child.cwd);
    return parent.remoteRun === true && child.remoteSideChat === true && parent.remoteSideChat === true &&
      view.remoteAuth?.sideChat !== false && alias !== undefined && alias === remoteAlias(parent.cwd);
  }

  handoff(index: number, text: string, direct: boolean): void {
    const view = this.host.view;
    const parent = this.parent(index);
    if (view === undefined || parent === undefined || text.trim().length === 0) return;
    if (direct && this.direct(index)) {
      if (this.pending !== undefined) return;
      const request = util.generateRandomUUID();
      const op: HandoffOp = { action: 'handoff', id: view.id, turnIndex: index, text: text };
      const msg: WebviewMsg = { type: 'sideChat', sessionId: parent, requestId: request, op: op };
      this.pending = msg;
      this.host.post(msg);
      this.timeout = setTimeout(() => this.answered(request, t('panel.error.timeout')), 20000);
      return;
    }
    const item = handoffDraft(view, index, text, t('sideChat.from'));
    const attachment = PastedText.attachment(text, item.name ?? '');
    attachment.context = item.context;
    const draft = this.host.composer.draftFor(parent);
    if (!draft.staged.some((a: Attachment) => a.kind === 'text' && a.blob === attachment.blob &&
      a.context?.sourceId === item.context?.sourceId && a.context?.uri === item.context?.uri)) {
      draft.staged = draft.staged.concat([attachment]);
    }
    this.host.open(parent);
  }

  answered(request: string, error?: string): void {
    const msg = this.pending;
    if (msg === undefined || request !== msg.requestId) return;
    clearTimeout(this.timeout);
    this.pending = undefined;
    this.host.toast = error ?? t('sideChat.sent');
    if (error === undefined && msg.sessionId !== undefined && (msg.op as HandoffOp).id === this.host.view?.id) {
      this.host.open(msg.sessionId);
    }
  }
}
