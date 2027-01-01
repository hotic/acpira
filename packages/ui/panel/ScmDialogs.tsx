import type { ScmRepo } from '@acpira/shared/protocol';
import { t } from '../i18n';
import { Button } from '../ui/Button';
import { Dialog } from '../ui/Dialog';
import { syncCountLabel } from './scmHistory';

const CARD = 'flex w-full max-w-(--confirm-w,22rem) flex-col gap-gap rounded-lg border border-line bg-bg-1 p-pad shadow-pop';

// Confirm discarding tracked/untracked changes before running git checkout / trash.
export function DiscardDialog({ count, onClose, onConfirm }: { count: number; onClose: () => void; onConfirm: () => void }) {
  return (
    <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }} modal>
      <Dialog.Portal>
        <Dialog.Popup onScrimClick={onClose} className="absolute inset-0 z-40 flex items-center justify-center bg-scrim p-pad">
          <div className={CARD}>
            <Dialog.Title className="m-0 text-2 font-medium text-fg-1">{t('scm.discardTitle')}</Dialog.Title>
            <Dialog.Description className="m-0 text-2 text-fg-2">{t('scm.discardBody', { n: count })}</Dialog.Description>
            <div className="flex justify-end gap-gap-half">
              <Button onClick={onClose}>{t('common.cancel')}</Button>
              <Button variant="primary" onClick={onConfirm}>{t('scm.discardConfirm')}</Button>
            </div>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

// Shown when local and remote branches have diverged so fast-forward pull cannot run automatically:
// hands the reconciliation cleanly to the current Agent.
export function DivergedDialog({ repo, onClose, onAskAgent }: {
  repo: ScmRepo;
  onClose: () => void;
  onAskAgent: () => void;
}) {
  const branch = repo.branch ?? repo.head ?? 'HEAD';
  const upstream = repo.upstream ?? 'upstream';
  const counts = syncCountLabel(repo.behind, repo.ahead);
  return (
    <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }} modal>
      <Dialog.Portal>
        <Dialog.Popup onScrimClick={onClose} className="absolute inset-0 z-40 flex items-center justify-center bg-scrim p-pad">
          <div className={CARD}>
            <Dialog.Title className="m-0 text-2 font-medium text-fg-1">{t('scm.divergedTitle')}</Dialog.Title>
            <Dialog.Description className="m-0 text-2 text-fg-2">
              {counts ? t('scm.divergedBody', { branch, upstream, counts }) : t('scm.divergedBodySimple', { branch, upstream })}
            </Dialog.Description>
            <div className="flex justify-end gap-gap-half">
              <Button onClick={onClose}>{t('common.cancel')}</Button>
              <Button variant="primary" onClick={onAskAgent}>{t('scm.askAgent')}</Button>
            </div>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}

export interface DirtyTreeBlocked {
  repo: ScmRepo;
  op: 'pull' | 'checkout';
  target?: string;
}

// Shown when git refuses a pull or branch switch because uncommitted or untracked local files would be overwritten:
// hands the reconciliation cleanly to the current Agent.
export function DirtyTreeDialog({ blocked, onClose, onAskAgent }: {
  blocked: DirtyTreeBlocked;
  onClose: () => void;
  onAskAgent: () => void;
}) {
  const { repo, op, target } = blocked;
  const branch = repo.branch ?? repo.head ?? 'HEAD';
  const upstream = repo.upstream ?? 'upstream';
  const description = op === 'checkout'
    ? t('scm.dirtyTreeCheckoutBody', { target: target ?? 'branch' })
    : t('scm.dirtyTreePullBody', { branch, upstream });
  return (
    <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }} modal>
      <Dialog.Portal>
        <Dialog.Popup onScrimClick={onClose} className="absolute inset-0 z-40 flex items-center justify-center bg-scrim p-pad">
          <div className={CARD}>
            <Dialog.Title className="m-0 text-2 font-medium text-fg-1">{t('scm.dirtyTreeTitle')}</Dialog.Title>
            <Dialog.Description className="m-0 text-2 text-fg-2">{description}</Dialog.Description>
            <div className="flex justify-end gap-gap-half">
              <Button onClick={onClose}>{t('common.cancel')}</Button>
              <Button variant="primary" onClick={onAskAgent}>{t('scm.askAgent')}</Button>
            </div>
          </div>
        </Dialog.Popup>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
