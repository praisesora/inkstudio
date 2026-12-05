import React, { useCallback, useEffect, useId, useRef, useState } from 'react';
import { GripHorizontal, Layers, X } from 'lucide-react';
import { CanvasTextureSettings, sanitizeCanvasTextureSettings } from '../types/editor';
import { CanvasTexturePicker, getCanvasTextureLabel } from './CanvasTexturePicker';
import { isImeComposing, useI18n } from '../i18n';

export interface CanvasTextureModalProps {
  isOpen: boolean;
  currentTexture: CanvasTextureSettings | null;
  onPreview: (next: CanvasTextureSettings | null) => void;
  onApply: (
    next: CanvasTextureSettings | null,
    initialTexture: CanvasTextureSettings | null
  ) => void;
  onClose: () => void;
}

export const CanvasTextureModal: React.FC<CanvasTextureModalProps> = ({
  isOpen,
  currentTexture,
  onPreview,
  onApply,
  onClose,
}) => {
  const { t, td } = useI18n();
  const titleId = useId();
  const [draft, setDraft] = useState<CanvasTextureSettings | null>(() =>
    sanitizeCanvasTextureSettings(currentTexture)
  );
  const initialTextureRef = useRef<CanvasTextureSettings | null>(null);
  const wasOpenRef = useRef(false);

  // Draggable floating position so users can slide the modal aside to inspect their canvas live
  const [pos, setPos] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const dragRef = useRef<{
    active: boolean;
    startX: number;
    startY: number;
    initX: number;
    initY: number;
  }>({ active: false, startX: 0, startY: 0, initX: 0, initY: 0 });

  useEffect(() => {
    if (isOpen && !wasOpenRef.current) {
      const initial = sanitizeCanvasTextureSettings(currentTexture);
      initialTextureRef.current = initial ? { ...initial } : null;
      setDraft(initial ? { ...initial } : null);
      setPos({ x: 0, y: 0 });
    }
    wasOpenRef.current = isOpen;
  }, [isOpen, currentTexture]);

  const handleDraftChange = useCallback(
    (next: CanvasTextureSettings | null) => {
      const clean = sanitizeCanvasTextureSettings(next);
      setDraft(clean);
      onPreview(clean);
    },
    [onPreview]
  );

  const handleCancel = useCallback(() => {
    onPreview(initialTextureRef.current);
    onClose();
  }, [onClose, onPreview]);

  const handleConfirm = useCallback(() => {
    onApply(draft, initialTextureRef.current);
    onClose();
  }, [draft, onApply, onClose]);

  useEffect(() => {
    if (!isOpen) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      if (e.key === 'Escape') {
        e.preventDefault();
        e.stopPropagation();
        handleCancel();
      } else if (e.key === 'Enter') {
        const target = e.target as HTMLElement | null;
        if (target instanceof HTMLButtonElement && !e.ctrlKey && !e.metaKey) return;
        e.preventDefault();
        e.stopPropagation();
        handleConfirm();
      }
    };
    window.addEventListener('keydown', onKeyDown, true);
    return () => window.removeEventListener('keydown', onKeyDown, true);
  }, [isOpen, handleCancel, handleConfirm]);

  const handleDragPointerDown = (e: React.PointerEvent<HTMLDivElement>) => {
    if ((e.target as HTMLElement).closest('button')) return;
    dragRef.current = {
      active: true,
      startX: e.clientX,
      startY: e.clientY,
      initX: pos.x,
      initY: pos.y,
    };
    e.currentTarget.setPointerCapture?.(e.pointerId);
  };

  const handleDragPointerMove = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragRef.current.active) return;
    setPos({
      x: dragRef.current.initX + (e.clientX - dragRef.current.startX),
      y: dragRef.current.initY + (e.clientY - dragRef.current.startY),
    });
  };

  const handleDragPointerUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (!dragRef.current.active) return;
    dragRef.current.active = false;
    e.currentTarget.releasePointerCapture?.(e.pointerId);
  };

  if (!isOpen) return null;

  const activeLabel = draft ? td(getCanvasTextureLabel(draft.textureId)) : t('None');

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby={titleId}
      data-testid="canvas-texture-modal"
      className="fixed inset-0 z-50 flex items-center justify-center p-4 select-none pointer-events-none"
    >
      {/* Very light backdrop keeps live DX12 canvas texture clearly inspectable behind dialog */}
      <div
        className="fixed inset-0 bg-black/15 pointer-events-auto"
        onClick={handleCancel}
        aria-hidden="true"
      />

      <div
        onClick={(e) => e.stopPropagation()}
        style={{ transform: `translate(${pos.x}px, ${pos.y}px)` }}
        className="relative pointer-events-auto w-full max-w-[460px] max-h-[85vh] bg-ui-panel border border-ui-default rounded-ui-lg shadow-ui-popover flex flex-col overflow-hidden text-xs text-ui-primary"
      >
        {/* Draggable Header */}
        <div
          onPointerDown={handleDragPointerDown}
          onPointerMove={handleDragPointerMove}
          onPointerUp={handleDragPointerUp}
          onPointerCancel={handleDragPointerUp}
          className="h-10 px-4 bg-ui-header border-b border-ui-subtle flex items-center justify-between gap-2 shrink-0 cursor-move"
        >
          <div className="flex items-center gap-2 min-w-0">
            <Layers className="w-3.5 h-3.5 text-ui-accent shrink-0" />
            <h2 id={titleId} className="text-xs font-medium text-ui-primary truncate">
              {t('Canvas Texture')}
            </h2>
            <span className="text-[10px] font-ui-mono px-1.5 py-0.5 rounded-ui-xs bg-ui-input border border-ui-subtle text-ui-muted truncate">
              {draft ? `${activeLabel} · ${Math.round(draft.strength * 100)}%` : activeLabel}
            </span>
          </div>
          <div className="flex items-center gap-1 shrink-0">
            <GripHorizontal className="w-3.5 h-3.5 text-ui-icon-muted" aria-hidden="true" />
            <button
              type="button"
              onClick={handleCancel}
              aria-label={t('Cancel')}
              title={t('Cancel (Esc)')}
              className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer"
            >
              <X className="w-3.5 h-3.5" />
            </button>
          </div>
        </div>

        {/* Picker Body */}
        <div className="p-4 overflow-y-auto min-h-0">
          <CanvasTexturePicker value={draft} onChange={handleDraftChange} />
        </div>

        {/* Footer */}
        <div className="h-12 px-4 bg-ui-header border-t border-ui-subtle flex items-center justify-between shrink-0">
          <span className="text-[10px] text-ui-muted">
            {t('Live preview active — drag header to move')}
          </span>
          <div className="flex items-center gap-2">
            <button
              type="button"
              data-testid="canvas-texture-cancel"
              onClick={handleCancel}
              className="px-3 py-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default text-ui-primary text-xs font-medium transition-colors cursor-pointer"
            >
              {t('Cancel')}
            </button>
            <button
              type="button"
              data-testid="canvas-texture-apply"
              onClick={handleConfirm}
              className="px-3.5 py-1.5 rounded-ui-sm bg-ui-accent text-ui-accent-contrast text-xs font-medium transition-opacity hover:opacity-90 cursor-pointer"
            >
              {t('Apply')}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
};
