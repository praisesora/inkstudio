import React from 'react';
import { ArrowDownToLine, ArrowRight, X } from 'lucide-react';
import { isTauriEnvironment } from '../hooks/useMultiplayer';
import { updaterService } from '../services/updaterService';
import { useUpdaterStore } from '../stores/useUpdaterStore';
import { useI18n } from '../i18n';

export const UpdateToast: React.FC = () => {
  const { t } = useI18n();
  const status = useUpdaterStore((s) => s.status);
  const availableVersion = useUpdaterStore((s) => s.availableVersion);
  const isBannerDismissed = useUpdaterStore((s) => s.isBannerDismissed);
  const isModalOpen = useUpdaterStore((s) => s.isModalOpen);
  const canSelfUpdate = useUpdaterStore((s) => s.canSelfUpdate);

  if (!isTauriEnvironment()) return null;
  if (status !== 'available' || !availableVersion || isBannerDismissed || isModalOpen) {
    return null;
  }

  return (
    <div
      role="status"
      aria-live="polite"
      className="fixed bottom-12 right-5 z-50 animate-in fade-in slide-in-from-bottom-4 duration-200 select-none"
    >
      <div className="flex items-center gap-3 rounded-ui-lg border border-ui-accent-border bg-ui-floating px-3.5 py-2.5 shadow-ui-popover text-ui-primary">
        <div className="flex items-center justify-center w-7 h-7 rounded-ui-md bg-ui-header border border-ui-subtle text-ui-accent shrink-0">
          <ArrowDownToLine className="w-3.5 h-3.5" />
        </div>

        <div className="min-w-0">
          <div className="flex items-center gap-1.5">
            <span className="text-[11px] font-semibold text-ui-primary">
              {t('Update Available')}
            </span>
            <span className="px-1.5 py-0.5 rounded-ui-xs bg-ui-header border border-ui-subtle font-ui-mono tabular-nums text-[10px] text-ui-accent">
              v{availableVersion}
            </span>
          </div>
          <div className="text-[10px] text-ui-muted mt-0.5">
            {canSelfUpdate
              ? t('A new version of Ink Studio is ready to install')
              : t('A new version of Ink Studio is available')}
          </div>
        </div>

        <div className="flex items-center gap-1.5 pl-1 shrink-0">
          <button
            type="button"
            onClick={() => updaterService.openUpdateModal()}
            className="flex items-center gap-1 rounded-ui-sm bg-ui-accent text-ui-accent-contrast hover:bg-ui-accent-hover px-2.5 py-1.5 text-[11px] font-medium transition-colors cursor-pointer"
          >
            <span>{canSelfUpdate ? t('View & Install') : t('View Update')}</span>
            <ArrowRight className="w-3 h-3" />
          </button>

          <button
            type="button"
            onClick={() => updaterService.dismissBanner()}
            className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:bg-ui-control-hover hover:text-ui-primary transition-colors cursor-pointer"
            title={t('Dismiss notification')}
            aria-label={t('Dismiss update notification')}
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>
    </div>
  );
};
