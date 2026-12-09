import React, { useCallback, useEffect, useState } from 'react';
import { HelpCircle, Loader2, X } from 'lucide-react';
import { uiStoreActions, useDocumentStore, useUiStore } from '../stores';
import {
  SaveDocumentResult,
  cancelAppClose,
  finalizeAppClose,
  findNextPendingDirtyIndex,
  formatCanvasDisplayName,
} from '../utils/appCloseFlow';
import { isImeComposing, useI18n } from '../i18n';

function renderHighlightedTemplate(
  template: string,
  token: string,
  highlight: React.ReactNode
): React.ReactNode {
  const idx = template.indexOf(token);
  if (idx === -1) return template;
  return (
    <>
      {template.slice(0, idx)}
      {highlight}
      {template.slice(idx + token.length)}
    </>
  );
}

export interface CloseConfirmModalProps {
  onSaveDocumentById: (docId: string) => Promise<SaveDocumentResult>;
  onCloseDocumentById?: (docId: string) => void;
  onFinalizeClose?: () => Promise<void>;
}

export const CloseConfirmModal: React.FC<CloseConfirmModalProps> = React.memo(
  ({ onSaveDocumentById, onCloseDocumentById, onFinalizeClose }) => {
    const { t } = useI18n();
    const prompt = useUiStore((s) => s.appClosePrompt);
    const documents = useDocumentStore((s) => s.documents);
    const [dontShowAgain, setDontShowAgain] = useState(false);

    useEffect(() => {
      if (prompt.isOpen) {
        setDontShowAgain(false);
      }
    }, [prompt.isOpen, prompt.step]);

    const runFinalize = useCallback(async () => {
      if (onFinalizeClose) {
        await onFinalizeClose();
      } else {
        await finalizeAppClose();
      }
    }, [onFinalizeClose]);

    const closeSingleDocumentAndReset = useCallback(
      (docId: string) => {
        uiStoreActions.resetAppClosePrompt();
        onCloseDocumentById?.(docId);
      },
      [onCloseDocumentById]
    );

    const handleCancel = useCallback(() => {
      cancelAppClose();
    }, []);

    useEffect(() => {
      if (!prompt.isOpen) return;
      const handleKeyDown = (e: KeyboardEvent) => {
        if (isImeComposing(e)) return;
        if (e.key === 'Escape' && !useUiStore.getState().appClosePrompt.isBusy) {
          e.preventDefault();
          e.stopPropagation();
          cancelAppClose();
        }
      };
      window.addEventListener('keydown', handleKeyDown, true);
      return () => window.removeEventListener('keydown', handleKeyDown, true);
    }, [prompt.isOpen]);

    const advanceOrFinalize = useCallback(
      async (afterIndex: number, pendingDocIds: string[]) => {
        const latestDocs = useDocumentStore.getState().documents;
        const nextIdx = findNextPendingDirtyIndex(pendingDocIds, afterIndex, latestDocs);
        if (nextIdx >= 0) {
          uiStoreActions.setAppClosePrompt((prev) => ({
            ...prev,
            step: 'per-canvas',
            currentIndex: nextIdx,
            isBusy: false,
          }));
        } else {
          await runFinalize();
        }
      },
      [runFinalize]
    );

    const handleConfirmChanges = useCallback(async () => {
      const state = useUiStore.getState().appClosePrompt;
      if (state.isBusy) return;
      const latestDocs = useDocumentStore.getState().documents;
      const stillDirtyIds = state.pendingDocIds.filter((id) =>
        latestDocs.some((d) => d.id === id && d.isDirty)
      );
      if (stillDirtyIds.length === 0) {
        await runFinalize();
        return;
      }
      uiStoreActions.setAppClosePrompt({
        isOpen: true,
        step: 'per-canvas',
        pendingDocIds: stillDirtyIds,
        currentIndex: 0,
        isBusy: false,
      });
    }, [runFinalize]);

    const handleConfirmQuit = useCallback(async () => {
      if (useUiStore.getState().appClosePrompt.isBusy) return;
      if (dontShowAgain) {
        uiStoreActions.setConfirmBeforeCloseApp(false);
      }
      await runFinalize();
    }, [dontShowAgain, runFinalize]);

    const handleDiscardAll = useCallback(async () => {
      if (useUiStore.getState().appClosePrompt.isBusy) return;
      await runFinalize();
    }, [runFinalize]);

    const handleSaveCurrent = useCallback(async () => {
      const state = useUiStore.getState().appClosePrompt;
      if (state.isBusy || state.step !== 'per-canvas') return;

      const targetDocId = state.pendingDocIds[state.currentIndex];
      if (!targetDocId) {
        if (state.mode === 'document') {
          uiStoreActions.resetAppClosePrompt();
        } else {
          await runFinalize();
        }
        return;
      }

      uiStoreActions.setAppClosePrompt((prev) => ({ ...prev, isBusy: true }));
      const result = await onSaveDocumentById(targetDocId);
      if (result === 'saved') {
        if (state.mode === 'document') {
          closeSingleDocumentAndReset(targetDocId);
        } else {
          await advanceOrFinalize(state.currentIndex, state.pendingDocIds);
        }
      } else {
        // Keep modal open on the same canvas if user canceled the Save dialog or save failed.
        uiStoreActions.setAppClosePrompt((prev) =>
          prev.isOpen ? { ...prev, isBusy: false } : prev
        );
      }
    }, [advanceOrFinalize, closeSingleDocumentAndReset, onSaveDocumentById, runFinalize]);

    const handleDoNotSaveCurrent = useCallback(async () => {
      const state = useUiStore.getState().appClosePrompt;
      if (state.isBusy || state.step !== 'per-canvas') return;
      if (state.mode === 'document') {
        const targetDocId = state.pendingDocIds[state.currentIndex];
        if (targetDocId) {
          closeSingleDocumentAndReset(targetDocId);
        } else {
          uiStoreActions.resetAppClosePrompt();
        }
        return;
      }
      await advanceOrFinalize(state.currentIndex, state.pendingDocIds);
    }, [advanceOrFinalize, closeSingleDocumentAndReset]);

    if (!prompt.isOpen) return null;

    const currentDocId = prompt.pendingDocIds[prompt.currentIndex];
    const currentDoc = currentDocId ? documents.find((d) => d.id === currentDocId) : undefined;
    const currentDocName = formatCanvasDisplayName(currentDoc?.name);
    const totalPending = prompt.pendingDocIds.length;
    const stepKey = `${prompt.step}-${prompt.currentIndex}`;

    return (
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby="close-confirm-modal-title"
        data-testid="close-confirm-modal"
        className="fixed inset-0 z-[60] flex items-center justify-center bg-ui-overlay p-4 select-none"
      >
        <div className="bg-ui-panel rounded-ui-lg shadow-ui-popover w-full max-w-[430px] overflow-hidden text-xs text-ui-primary border border-ui-default">
          {/* Title Bar */}
          <div className="h-10 px-4 flex items-center justify-between bg-ui-header border-b border-ui-subtle">
            <div className="flex items-center gap-2 min-w-0">
              <span
                id="close-confirm-modal-title"
                className="text-xs font-medium text-ui-primary tracking-wide"
              >
                Ink Studio
              </span>
              {prompt.step === 'per-canvas' && totalPending > 1 && (
                <span className="text-[10px] font-ui-mono tabular-nums text-ui-muted bg-ui-control px-1.5 py-0.5 rounded-ui-xs">
                  {prompt.currentIndex + 1} / {totalPending}
                </span>
              )}
            </div>
            {!prompt.isBusy && (
              <button
                type="button"
                onClick={handleCancel}
                aria-label={t('Cancel close')}
                title={t('Cancel (Esc)')}
                className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            )}
          </div>

          {/* Body */}
          <div className="px-5 py-5 flex items-start gap-3.5">
            <div className="w-9 h-9 rounded-full bg-ui-control border border-ui-default flex items-center justify-center shrink-0 mt-0.5 text-ui-icon">
              <HelpCircle className="w-5 h-5" />
            </div>

            <div className="flex-1 min-w-0 space-y-1 text-[12.5px] leading-relaxed text-ui-primary">
              {prompt.step === 'confirm-quit' && (
                <>
                  <p>{t('Are you sure you want to close Ink Studio?')}</p>
                  <label className="mt-2.5 flex items-center gap-2 text-[11.5px] text-ui-secondary hover:text-ui-primary cursor-pointer select-none">
                    <input
                      type="checkbox"
                      data-testid="close-confirm-dont-show-again"
                      disabled={prompt.isBusy}
                      checked={dontShowAgain}
                      onChange={(e) => setDontShowAgain(e.target.checked)}
                    />
                    <span>{t("Don't show this message again")}</span>
                  </label>
                </>
              )}

              {prompt.step === 'summary' && (
                <>
                  <p>
                    {renderHighlightedTemplate(
                      t('There are {count} canvases with unsaved changes.'),
                      '{count}',
                      <span className="font-semibold text-ui-primary tabular-nums">
                        {totalPending}
                      </span>
                    )}
                  </p>
                  <p className="text-ui-secondary">
                    {t('Do you want to confirm these changes before closing?')}
                  </p>
                </>
              )}

              {prompt.step === 'per-canvas' && (
                <p className="break-words">
                  {renderHighlightedTemplate(
                    t('{name} has been changed. Do you want to save it?'),
                    '{name}',
                    <span className="font-semibold text-ui-primary">{currentDocName}</span>
                  )}
                </p>
              )}
            </div>
          </div>

          {/* Actions */}
          <div
            key={stepKey}
            className="px-4 py-2.5 bg-ui-header border-t border-ui-subtle flex items-center justify-end gap-2"
          >
            {prompt.step === 'confirm-quit' && (
              <>
                <button
                  type="button"
                  autoFocus
                  disabled={prompt.isBusy}
                  onClick={() => void handleConfirmQuit()}
                  className="px-3.5 py-1.5 rounded-ui-sm bg-ui-accent text-ui-accent-contrast hover:opacity-90 disabled:opacity-50 font-medium transition-opacity cursor-pointer inline-flex items-center gap-1.5"
                >
                  {prompt.isBusy && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
                  <span>{t('Close')}</span>
                </button>
                <button
                  type="button"
                  disabled={prompt.isBusy}
                  onClick={handleCancel}
                  className="px-3.5 py-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default disabled:opacity-50 text-ui-primary transition-colors cursor-pointer"
                >
                  {t('Cancel')}
                </button>
              </>
            )}

            {prompt.step === 'summary' && (
              <>
                <button
                  type="button"
                  autoFocus
                  disabled={prompt.isBusy}
                  onClick={() => void handleConfirmChanges()}
                  className="px-3.5 py-1.5 rounded-ui-sm bg-ui-accent text-ui-accent-contrast hover:opacity-90 disabled:opacity-50 font-medium transition-opacity cursor-pointer"
                >
                  {t('Confirm changes...')}
                </button>
                <button
                  type="button"
                  disabled={prompt.isBusy}
                  onClick={() => void handleDiscardAll()}
                  className="px-3.5 py-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default disabled:opacity-50 text-ui-primary transition-colors cursor-pointer inline-flex items-center gap-1.5"
                >
                  {prompt.isBusy && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
                  <span>{t('Discard changes')}</span>
                </button>
                <button
                  type="button"
                  disabled={prompt.isBusy}
                  onClick={handleCancel}
                  className="px-3.5 py-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default disabled:opacity-50 text-ui-primary transition-colors cursor-pointer"
                >
                  {t('Cancel')}
                </button>
              </>
            )}

            {prompt.step === 'per-canvas' && (
              <>
                <button
                  type="button"
                  autoFocus
                  disabled={prompt.isBusy}
                  onClick={() => void handleSaveCurrent()}
                  className="px-4 py-1.5 rounded-ui-sm bg-ui-accent text-ui-accent-contrast hover:opacity-90 disabled:opacity-50 font-medium transition-opacity cursor-pointer inline-flex items-center gap-1.5"
                >
                  {prompt.isBusy && <Loader2 className="w-3.5 h-3.5 animate-spin" />}
                  <span>{prompt.isBusy ? t('Saving...') : t('Save')}</span>
                </button>
                <button
                  type="button"
                  disabled={prompt.isBusy}
                  onClick={() => void handleDoNotSaveCurrent()}
                  className="px-3.5 py-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default disabled:opacity-50 text-ui-primary transition-colors cursor-pointer"
                >
                  {t('Do Not Save')}
                </button>
                <button
                  type="button"
                  disabled={prompt.isBusy}
                  onClick={handleCancel}
                  className="px-3.5 py-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default disabled:opacity-50 text-ui-primary transition-colors cursor-pointer"
                >
                  {t('Cancel')}
                </button>
              </>
            )}
          </div>
        </div>
      </div>
    );
  }
);

CloseConfirmModal.displayName = 'CloseConfirmModal';
