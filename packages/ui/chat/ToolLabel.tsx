import type { ToolCallBlock } from '@acpira/shared/transcript';
import { t } from '../i18n';
import { RowLabel } from '../ui/Row';
import { toolVerb } from './folding';

// The heading's text and shimmer share the phase status, including gaps between same-kind calls. Individual
// results stay completed; the label keeps its natural width and the row supplies the gap before the target.
export function ToolLabel({ block, continuing = false }: { block: ToolCallBlock; continuing?: boolean }) {
  const status = continuing && block.status === 'completed' ? 'in_progress' : block.status;
  return <RowLabel shimmer={status === 'in_progress' && block.observation !== 'unknown'} syncShimmer>
    {toolVerb(block, status)}
  </RowLabel>;
}

// The files a head names: two by name, the rest as a count
export function namesLabel(names: string[]): string {
  const sep = t('turns.nameSep');
  return names.length <= 2 ? names.join(sep) : t('turns.groupFiles', { names: names.slice(0, 2).join(sep), n: names.length });
}
