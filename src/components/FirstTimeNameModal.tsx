import React, { useState } from 'react';
import { User, Check } from 'lucide-react';
import { isImeComposing, useI18n } from '../i18n';

interface FirstTimeNameModalProps {
  isOpen: boolean;
  onSaveName: (name: string) => void;
}

export const FirstTimeNameModal: React.FC<FirstTimeNameModalProps> = ({
  isOpen,
  onSaveName,
}) => {
  const { t } = useI18n();
  const [name, setName] = useState('');

  if (!isOpen) return null;

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const finalName = name.trim() || t('Artist');
    onSaveName(finalName);
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="first-time-name-title"
      className="fixed inset-0 z-50 flex items-center justify-center bg-ui-overlay p-4 select-none"
    >
      <div className="bg-ui-panel border border-ui-default rounded-ui-lg shadow-ui-popover w-full max-w-[400px] overflow-hidden text-xs text-ui-primary">
        {/* Title Bar */}
        <div className="h-10 px-4 bg-ui-header border-b border-ui-subtle flex items-center gap-2">
          <User className="w-3.5 h-3.5 text-ui-accent shrink-0" />
          <h2 id="first-time-name-title" className="text-xs font-medium text-ui-primary tracking-wide">
            {t('Artist Profile')}
          </h2>
        </div>

        <form onSubmit={handleSubmit}>
          <div className="p-4 space-y-2">
            <label htmlFor="user-name-input" className="block text-[11px] font-medium text-ui-primary">
              {t('Display Name')}
            </label>
            <input
              id="user-name-input"
              type="text"
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              onKeyDown={(e) => {
                if (isImeComposing(e) && e.key === 'Enter') {
                  e.preventDefault();
                }
              }}
              placeholder={t('Artist')}
              maxLength={40}
              className="w-full px-3 py-2 bg-ui-input border border-ui-default rounded-ui-sm text-xs text-ui-primary placeholder:text-ui-muted/60 focus:border-ui-focus outline-none"
            />
            <p className="text-[11px] text-ui-muted">
              {t('Configures session metadata. Editable anytime in Preferences.')}
            </p>
          </div>

          <div className="px-4 py-2.5 bg-ui-header border-t border-ui-subtle flex items-center justify-end">
            <button
              type="submit"
              className="inline-flex items-center gap-1.5 px-4 py-1.5 rounded-ui-sm bg-ui-accent text-ui-accent-contrast hover:bg-ui-accent-hover text-xs font-medium transition-colors cursor-pointer"
            >
              <Check className="w-3.5 h-3.5" />
              <span>{t('Continue')}</span>
            </button>
          </div>
        </form>
      </div>
    </div>
  );
};
