import { memo } from 'react';
import { Mic } from 'lucide-react';
import { t, useLocale } from '../i18n';
import { Chip, IconButton } from '../ui/Button';
import { cn } from '../ui/cn';
import { languageTag, type DictationState } from './dictation';

// The prompt field's microphone, lit while it listens; beside it then the language it hears, a click to the next one
export const DictationButton = memo(function DictationButton({ state, language, languages, onToggle, onNextLanguage }: {
  state: DictationState;
  language?: string;
  languages: readonly string[];
  onToggle: () => void;
  onNextLanguage: () => void;
}) {
  useLocale();
  const on = state !== 'idle';
  const label = on ? t('composer.dictate.stop') : t('composer.dictate');
  // The caret stays where the words go
  const keepCaret = (e: { preventDefault(): void }) => e.preventDefault();
  return (
    <>
      {on && language && (
        <Chip caret={false} className="shrink-0" title={t('composer.dictate.language')} aria-label={`${t('composer.dictate.language')}: ${language}`}
          onMouseDown={keepCaret} onClick={onNextLanguage}>{languageTag(language, languages)}</Chip>
      )}
      <IconButton size="sm" className={cn('shrink-0 rounded-sm', on && 'text-accent', state === 'listening' && 'animate-pulse')} title={label} aria-label={label}
        aria-pressed={on} onMouseDown={keepCaret} onClick={onToggle}><Mic /></IconButton>
    </>
  );
});
