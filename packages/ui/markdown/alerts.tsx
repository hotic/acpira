import type { ComponentProps, ComponentType } from 'react';
import type { ExtraProps } from 'streamdown';
import { Info, Lightbulb, MessageSquareWarning, OctagonAlert, TriangleAlert } from 'lucide-react';
import type { MsgKey } from '@acpira/shared/i18n/core';
import { t, useLocale } from '../i18n';

// GitHub-style blockquote alerts (`> [!NOTE]`, `> [!TIP]`, `> [!IMPORTANT]`, `> [!WARNING]`, `> [!CAUTION]`).
// Standard GFM places the marker on its own line; models also write it inline before the opening sentence
// (`> [!TIP] Summary...`), so both forms are accepted while rejecting adjacent text like `[!TIP]foo`.
export const ALERT_KINDS = ['note', 'tip', 'important', 'warning', 'caution'] as const;
export type AlertKind = (typeof ALERT_KINDS)[number];

interface AlertMeta {
  Icon: ComponentType<{ className?: string; strokeWidth?: number; 'aria-hidden'?: boolean | 'true' | 'false' }>;
  labelKey: MsgKey;
}

const ALERT_META: Record<AlertKind, AlertMeta> = {
  note: { Icon: Info, labelKey: 'prose.alert.note' },
  tip: { Icon: Lightbulb, labelKey: 'prose.alert.tip' },
  important: { Icon: MessageSquareWarning, labelKey: 'prose.alert.important' },
  warning: { Icon: TriangleAlert, labelKey: 'prose.alert.warning' },
  caution: { Icon: OctagonAlert, labelKey: 'prose.alert.caution' },
};

const ALERT_SET = new Set<string>(ALERT_KINDS);
const ALERT_MARKER = /^\[!(NOTE|TIP|IMPORTANT|WARNING|CAUTION)\](?:([ \t]*\r?\n|[ \t]+)|$)/i;

interface HastNode {
  type: string;
  tagName?: string;
  value?: string;
  properties?: Record<string, unknown>;
  children?: HastNode[];
}

function isBlankText(node: HastNode): boolean {
  return node.type === 'text' && !(node.value ?? '').trim();
}

function isEmptyParagraph(node: HastNode): boolean {
  const children = node.children;
  return !children || children.every(isBlankText);
}

// Detects an alert marker at the start of a blockquote's first paragraph, strips the marker (and an
// empty leading paragraph if nothing follows it), and returns the normalized alert kind.
function consumeAlertMarker(blockquote: HastNode): AlertKind | undefined {
  const children = blockquote.children;
  if (!children) return undefined;
  const firstIndex = children.findIndex(child => !isBlankText(child));
  if (firstIndex < 0) return undefined;
  const first = children[firstIndex]!;
  if (first.type !== 'element' || first.tagName !== 'p' || !first.children?.length) return undefined;

  const pChildren = first.children;
  const lead = pChildren[0]!;
  if (lead.type !== 'text' || typeof lead.value !== 'string') return undefined;

  const match = ALERT_MARKER.exec(lead.value);
  if (!match) return undefined;

  const kind = match[1]!.toLowerCase() as AlertKind;
  const hadSeparator = match[2] !== undefined;
  const rest = lead.value.slice(match[0].length);

  // Without trailing whitespace or newline, accept only when nothing else follows on the line
  // (end of paragraph or an explicit `<br>` hard break), so `[!TIP]`code`` stays literal.
  if (!hadSeparator && rest === '' && pChildren.length > 1) {
    const next = pChildren[1]!;
    if (next.type !== 'element' || next.tagName !== 'br') return undefined;
  }

  if (rest) {
    lead.value = rest;
  } else {
    pChildren.shift();
    if (pChildren[0]?.type === 'element' && pChildren[0].tagName === 'br') {
      pChildren.shift();
      const afterBr = pChildren[0];
      if (afterBr?.type === 'text' && typeof afterBr.value === 'string') {
        afterBr.value = afterBr.value.replace(/^\r?\n/, '');
        if (!afterBr.value) pChildren.shift();
      }
    }
  }

  if (isEmptyParagraph(first)) {
    children.splice(firstIndex, 1);
  }
  return kind;
}

function walkAlerts(node: HastNode): void {
  const children = node.children;
  if (!children) return;
  for (const child of children) walkAlerts(child);
  if (node.type === 'element' && node.tagName === 'blockquote') {
    const kind = consumeAlertMarker(node);
    if (kind) {
      node.properties = { ...node.properties, dataAlert: kind };
    }
  }
}

// Runs after sanitize / harden so `data-alert` survives untouched and before glyphRuns so the stripped
// marker never enters streamed character runs.
export function rewriteAlerts() {
  return (tree: HastNode) => walkAlerts(tree);
}

function alertKindOf(value: unknown): AlertKind | undefined {
  return typeof value === 'string' && ALERT_SET.has(value) ? value as AlertKind : undefined;
}

function AlertBlockquote({ kind, children, ...props }: ComponentProps<'blockquote'> & { kind: AlertKind }) {
  useLocale();
  const { Icon, labelKey } = ALERT_META[kind];
  return (
    <blockquote {...props} data-alert={kind}>
      <div className="acp-alert-title">
        <Icon className="size-icon shrink-0" strokeWidth={1.75} aria-hidden="true" />
        <span>{t(labelKey)}</span>
      </div>
      {children}
    </blockquote>
  );
}

export function Blockquote({ node: _node, children, ...props }: ComponentProps<'blockquote'> & ExtraProps) {
  const kind = alertKindOf((props as Record<string, unknown>)['data-alert']);
  if (!kind) return <blockquote {...props}>{children}</blockquote>;
  return <AlertBlockquote {...props} kind={kind}>{children}</AlertBlockquote>;
}
