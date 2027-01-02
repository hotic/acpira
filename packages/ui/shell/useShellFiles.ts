import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { imageMimeOf, stagedFileBlob } from '@acpira/shared/attachments';
import { parseRemoteFolder } from '@acpira/shared/remote';
import type { PermissionBlock, PlanDocumentBlock } from '@acpira/shared/transcript';
import { projectOf } from '../chat/sessionTree';
import { t } from '../i18n';
import { resolveSessionPath, type ToolFileActions } from '../markdown/fileLinks';
import { mediaKind, projectPath } from '../panel/files';
import { panel } from '../panel/store';
import { registerPanelTabOpener } from '../pluginSlots';
import type { ShellProps } from './ShellProps';

export const loadToolPanel = () => import('../panel/ToolPanel');
export const loadFileViewer = () => import('../panel/FileViewer');
export const loadFilesLayout = () => import('./FilesLayout');

type FileProps = Pick<ShellProps,
  'on' | 'categories' | 'activeSessionId' | 'agent' | 'status' | 'running' | 'cwd' | 'home' | 'theme' | 'controls' | 'hidden' | 'sample' | 'noProject'>;

interface FileSurface {
  desktop: boolean;
  // The folder the session on screen runs in, as its list row has it
  sessionCwd?: string;
  anyPanelModule: boolean;
  files: boolean;
  filesOn: boolean;
  viewActive: boolean;
  closeDrawer: () => void;
  blobUrl?: (blob: string) => string;
  copied: (write: Promise<unknown>, text: string) => void;
  plans: PlanDocumentBlock[];
  permissions: PermissionBlock[];
}

// File links share their resolution with the desktop panels and the plan cards, including staged media.
export function useShellFiles(p: FileProps, {
  desktop, sessionCwd, anyPanelModule, files, filesOn, viewActive, closeDrawer, blobUrl, copied, plans, permissions,
}: FileSurface) {
  const { on } = p;
  const plansRef = useRef(plans);
  plansRef.current = plans;
  // Desktop: a file of the session's project (or a plan document) opens in the tool panel (panel/ToolPanel.tsx) when the
  // built-in Files module is enabled, anything else in the editor
  const panelEnabled = desktop && anyPanelModule && !p.sample;
  const panelRoot = panelEnabled && !p.noProject ? p.cwd : undefined;
  // Project edits keep the session cwd. Only a change to its folders should rescan repositories.
  const scmFoldersKey = useMemo(() => {
    const meta = p.categories?.projectMeta;
    if (!panelRoot || !meta) return;
    const primary = projectOf(meta, panelRoot);
    const alias = parseRemoteFolder(panelRoot)?.alias;
    const others = [primary, ...(meta[primary]?.extra ?? [])].filter(f => f !== panelRoot && parseRemoteFolder(f)?.alias === alias);
    return others.length ? JSON.stringify(others) : undefined;
  }, [panelRoot, p.categories?.projectMeta]);
  // Eagerly preload the desktop panel chunk so opening or switching layouts never flashes while IDE hosts skip parsing it.
  useEffect(() => {
    if (!panelEnabled) return;
    if (panelRoot && files) void loadFilesLayout();
    else void loadToolPanel();
  }, [panelEnabled, panelRoot, files]);
  useLayoutEffect(() => {
    const sessionId = p.activeSessionId;
    if (!panelRoot || !sessionId || !viewActive) return;
    return registerPanelTabOpener(piece => {
      // A never-opened dock has not mounted its tabs or bound them to the current session yet.
      panel.setContext(sessionId, panelRoot);
      panel.openPlugin(piece.plugin, piece.id, piece.title || piece.plugin);
      closeDrawer();
    });
  }, [panelRoot, p.activeSessionId, viewActive, closeDrawer]);
  const filePanelRoot = filesOn ? panelRoot : undefined;
  useEffect(() => {
    if (filePanelRoot && plans.length) panel.syncPlans(filePanelRoot, plans);
  }, [filePanelRoot, plans]);
  const openPlanInEditor = useMemo(() => p.activeSessionId && on.openPlan
    ? (id: string) => on.openPlan!(p.activeSessionId!, id) : undefined, [p.activeSessionId, on.openPlan]);
  const planDoc = useMemo(() => ({
    controls: p.controls, hidden: p.hidden?.[p.agent.id], running: p.running, ready: p.status === 'ready', theme: p.theme, permissions,
    build: p.activeSessionId && on.buildPlan ? (id: string, model?: { configId: string; value: string }, optionId?: string) => on.buildPlan!(p.activeSessionId!, id, model, optionId) : undefined,
    open: p.activeSessionId && (filePanelRoot || on.openPlan)
      ? (plan: PlanDocumentBlock) => {
          if (filePanelRoot) void loadToolPanel().then(m => m.openPlanInPanel(filePanelRoot, plan));
          else on.openPlan?.(p.activeSessionId!, plan.id);
        }
      : undefined,
  }), [p.controls, p.hidden, p.agent.id, p.running, p.status, p.theme, permissions, p.activeSessionId, on.buildPlan, on.openPlan, filePanelRoot]);

  const [filePreview, setFilePreview] = useState<{
    src?: string; name?: string; mimeType?: string; path: string;
    pending?: Promise<string | undefined>; session: string;
  } | null>(null);
  useEffect(() => { setFilePreview(null); }, [p.activeSessionId]);
  // Closing a slow preview or switching sessions must not reopen it when the host replies.
  useEffect(() => {
    if (!filePreview?.pending || !blobUrl || filePreview.session !== p.activeSessionId) return;
    let active = true;
    void filePreview.pending.then(blob => {
      if (!active) return;
      if (blob) setFilePreview({ ...filePreview, pending: undefined, src: blobUrl(blob) });
      else {
        setFilePreview(null);
        on.openFile?.(filePreview.session, filePreview.path);
      }
    });
    return () => { active = false; };
  }, [filePreview, blobUrl, p.activeSessionId, on.openFile]);
  const openInEditor = useMemo(() => p.activeSessionId && on.openFile
    ? (path: string, line?: number) => on.openFile!(p.activeSessionId!, path, line) : undefined, [p.activeSessionId, on.openFile]);
  const previewImage = useMemo(() => {
    const sid = p.activeSessionId;
    if (!sid || !blobUrl) return undefined;
    return (path: string, blob?: string, mimeType?: string) => {
      const name = path.split(/[\\/]/).pop() || t('common.image');
      const mime = mimeType ?? imageMimeOf(path);
      const staged = blob ?? stagedFileBlob(path, sid);
      const preview = { session: sid, name, mimeType: mime, path };
      if (staged) setFilePreview({ ...preview, src: blobUrl(staged) });
      else if (on.imageBlob) setFilePreview({ ...preview, pending: on.imageBlob(sid, path).catch(() => undefined) });
      else on.openFile?.(sid, path);
    };
  }, [p.activeSessionId, blobUrl, on.imageBlob, on.openFile]);
  const openToolFile = useMemo(() => {
    const sid = p.activeSessionId;
    if (!sid || (!on.openFile && !filePanelRoot && !previewImage)) return undefined;
    return (path: string, line?: number) => {
      if (line === undefined && previewImage && imageMimeOf(path)) {
        previewImage(path);
        return;
      }
      const panelBase = filePanelRoot ? parseRemoteFolder(filePanelRoot)?.path ?? filePanelRoot : undefined;
      const resolved = resolveSessionPath(path, panelBase, p.home);
      const staged = stagedFileBlob(resolved, sid);
      const kind = staged && mediaKind(staged);
      if (filePanelRoot && staged && kind && blobUrl) {
        panel.openFile(filePanelRoot, resolved, line, { kind, src: blobUrl(staged) });
        return;
      }
      const rel = filePanelRoot ? projectPath(filePanelRoot, resolved) : undefined;
      if (filePanelRoot && rel !== undefined) {
        if (/\.plan\.md$/i.test(rel)) {
          void loadFileViewer().then(m => { m.preferMarkdownPreview(); panel.openFile(filePanelRoot, rel, line); });
        } else {
          panel.openFile(filePanelRoot, rel, line);
        }
        return;
      }
      const plan = filePanelRoot ? plansRef.current.find(b => b.path === path || b.path === resolved) : undefined;
      if (filePanelRoot && plan) { void loadToolPanel().then(m => m.openPlanInPanel(filePanelRoot, plan, line)); return; }
      if (filePanelRoot) {
        if (/\.plan\.md$/i.test(resolved)) {
          void loadFileViewer().then(m => { m.preferMarkdownPreview(); panel.openFile(filePanelRoot, resolved, line); });
        } else {
          panel.openFile(filePanelRoot, resolved, line);
        }
        return;
      }
      on.openFile?.(sid, path, line);
    };
  }, [p.activeSessionId, on.openFile, filePanelRoot, previewImage, p.home, blobUrl]);
  const activeCwdRef = useRef(sessionCwd);
  activeCwdRef.current = sessionCwd;
  const onHost = !!sessionCwd && !!parseRemoteFolder(sessionCwd);
  const homeRef = useRef(p.home);
  homeRef.current = p.home;
  const toolFileActions = useMemo<ToolFileActions | undefined>(() => {
    const sid = p.activeSessionId;
    if (!sid) return undefined;
    const revealInTree = filePanelRoot
      ? (path: string) => {
          const panelBase = parseRemoteFolder(filePanelRoot)?.path ?? filePanelRoot;
          const resolved = resolveSessionPath(path, panelBase, homeRef.current);
          const rel = projectPath(filePanelRoot, resolved)?.replace(/\/+$/, '');
          if (!rel || rel === '.') return undefined;
          return () => panel.revealFile(filePanelRoot, rel, files);
        }
      : undefined;
    return {
      openInEditor,
      openDefault: !onHost && on.openDefaultApp ? (path: string) => on.openDefaultApp!(sid, path) : undefined,
      revealInTree,
      // A remote host's files are not on this machine's disk; offer Download and Reveal in file tree instead
      revealInOS: !onHost && on.openFile ? (path: string) => on.openFile!(sid, path, undefined, true) : undefined,
      download: onHost && on.downloadFile ? (path: string) => on.downloadFile!(sid, path) : undefined,
      copyPath: (path: string) => {
        const raw = activeCwdRef.current ? parseRemoteFolder(activeCwdRef.current)?.path ?? activeCwdRef.current : undefined;
        copied(navigator.clipboard.writeText(resolveSessionPath(path, raw, homeRef.current)), t('session.project.copied'));
      },
      previewImage,
    };
  }, [p.activeSessionId, filePanelRoot, files, openInEditor, on.openDefaultApp, on.openFile, on.downloadFile, onHost, copied, previewImage]);
  return {
    panelEnabled, panelRoot, scmFoldersKey, filePanelRoot, openPlanInEditor, planDoc, filePreview, setFilePreview,
    openInEditor, openToolFile, toolFileActions,
  };
}
