import React, { useCallback, useState } from 'react';
import { Droplet, Grid3x3, Plus, Square, X } from '../icons';
import { isFolderLikeLayer, type ExpressionColor } from '../types/editor';
import { getEffectiveLockReason, getLockToastMessage } from '../hooks/layerManager/layerTreeOps';
import {
  LayerTintSwatch,
  addLayerTintSwatch,
  isSameTintSwatchPair,
  loadLayerTintSwatches,
  removeLayerTintSwatch,
  saveLayerTintSwatches,
} from '../utils/layerTintSwatches';
import { toggleToneMove, useToneMoveStore } from '../stores/useToneMoveStore';
import { useI18n } from '../i18n';
import { BorderEffectSettings, borderStrokeOf } from './LayerBorderControl';
import type { RightSidebarProps } from './RightSidebar';
import { ToneSettingsPanel } from './tone/ToneSettingsPanel';
import { ScrubSlider, SegmentedControl } from './ui';

export type LayerPropertyPanelProps = Pick<
  RightSidebarProps,
  | 'layers'
  | 'activeLayerId'
  | 'hasOpenDocument'
  | 'onUpdateLayerStyles'
  | 'onToggleTone'
  | 'onSetToneSettings'
  | 'onToggleLayerColor'
  | 'onSetLayerColor'
  | 'onSetLayerSubColor'
  | 'onSetLayerExpressionColor'
  | 'onSetLayerMonoThreshold'
  | 'onSetLayerMonoExpressMode'
  | 'onApplyExpressionColor'
  | 'onApplyLayerColor'
>;

const EffectButton: React.FC<{
  icon: React.ReactNode;
  label: string;
  active: boolean;
  disabled?: boolean;
  title?: string;
  onClick: () => void;
  'data-testid': string;
}> = ({ icon, label, active, disabled, title, ...rest }) => (
  <button
    {...rest}
    type="button"
    aria-pressed={active}
    disabled={disabled}
    title={title ?? label}
    className={`ui-icon-stroke flex-1 flex flex-col items-center gap-1 px-0.5 py-1.5 rounded-ui-xs border text-[10px] leading-tight text-center transition-colors focus:outline-none focus-visible:border-ui-focus ${
      active
        ? 'bg-ui-accent-subtle text-ui-accent border-ui-accent-border'
        : 'bg-ui-control text-ui-secondary border-ui-subtle enabled:hover:text-ui-primary enabled:hover:bg-ui-control-hover'
    } ${disabled ? 'opacity-45 cursor-not-allowed' : 'cursor-pointer'}`}
  >
    {icon}
    <span>{label}</span>
  </button>
);

const Section: React.FC<{ title: string; children: React.ReactNode }> = ({ title, children }) => (
  <section className="px-2 py-2 space-y-2 border-t border-ui-subtle">
    <h3 className="text-[10.5px] font-medium text-ui-secondary">{title}</h3>
    {children}
  </section>
);

/** Effects of the active layer: a button for each, and the settings of those that are on. */
export const LayerPropertyPanel: React.FC<LayerPropertyPanelProps> = ({
  layers,
  activeLayerId,
  hasOpenDocument = true,
  onUpdateLayerStyles,
  onToggleTone,
  onSetToneSettings,
  onToggleLayerColor,
  onSetLayerColor,
  onSetLayerSubColor,
  onSetLayerExpressionColor,
  onSetLayerMonoThreshold,
  onSetLayerMonoExpressMode,
  onApplyExpressionColor,
  onApplyLayerColor,
}) => {
  const { t, tc } = useI18n();
  const movingToneLayerId = useToneMoveStore((s) => s.layerId);
  const [layerTintSwatches, setLayerTintSwatches] = useState<LayerTintSwatch[]>(() =>
    loadLayerTintSwatches()
  );

  const handleAddLayerTintSwatch = useCallback((mainColor: string, subColor: string) => {
    setLayerTintSwatches((prev) => {
      const next = addLayerTintSwatch(prev, mainColor, subColor);
      if (next.length !== prev.length) {
        saveLayerTintSwatches(next);
      }
      return next;
    });
  }, []);

  const handleRemoveLayerTintSwatch = useCallback((swatchId: string) => {
    setLayerTintSwatches((prev) => {
      const next = removeLayerTintSwatch(prev, swatchId);
      saveLayerTintSwatches(next);
      return next;
    });
  }, []);

  const activeLayer = hasOpenDocument
    ? layers.find((l) => l.id === activeLayerId) || layers[0]
    : undefined;
  if (!activeLayer) return <div className="h-full bg-ui-panel" />;

  const lockReason = getEffectiveLockReason(layers, activeLayer.id);
  const lockTooltip = lockReason ? getLockToastMessage(lockReason) : undefined;
  const canHaveBorder = activeLayer.type !== 'adjustment' && Boolean(onUpdateLayerStyles);
  const hasColorEffects = !isFolderLikeLayer(activeLayer);
  const stroke = borderStrokeOf(activeLayer.styles);
  const updateStroke = (patch: Partial<typeof stroke>) =>
    onUpdateLayerStyles?.(activeLayer.id, { ...activeLayer.styles, stroke: { ...stroke, ...patch } });
  const currentMainTint = activeLayer.layerColor || '#1c73c2';
  const currentSubTint = activeLayer.layerSubColor || '#ffffff';
  const currentPairExists = layerTintSwatches.some((s) =>
    isSameTintSwatchPair(s, currentMainTint, currentSubTint)
  );

  return (
    <div data-testid="layer-property-panel" className="h-full min-h-0 overflow-y-auto bg-ui-panel">
      <div className="flex flex-wrap gap-1 p-2">
        {canHaveBorder && (
          <EffectButton
            data-testid="layer-effect-border"
            icon={<Square className="w-4 h-4" />}
            label={t('Border Effect')}
            active={stroke.enabled}
            disabled={Boolean(lockTooltip)}
            title={lockTooltip}
            onClick={() => updateStroke({ enabled: !stroke.enabled })}
          />
        )}
        {hasColorEffects && (
          <>
            <EffectButton
              data-testid="layer-effect-tone"
              icon={<Grid3x3 className="w-4 h-4" />}
              label={t('Screentone')}
              active={Boolean(activeLayer.toneEnabled)}
              onClick={() => onToggleTone?.(activeLayer.id)}
            />
            <EffectButton
              data-testid="layer-effect-tint"
              icon={<Droplet className="w-4 h-4" />}
              label={t('Layer Tint')}
              active={Boolean(activeLayer.layerColorEnabled)}
              onClick={() => onToggleLayerColor?.(activeLayer.id)}
            />
          </>
        )}
      </div>

      {hasColorEffects && (
        <Section title={t('Expression Color')}>
          <SegmentedControl<ExpressionColor>
            size="xs"
            fullWidth
            aria-label={t('Expression Color')}
            value={activeLayer.expressionColor || 'color'}
            onChange={(mode) => onSetLayerExpressionColor?.(activeLayer.id, mode)}
            options={[
              { value: 'color', label: t('Color') },
              { value: 'gray', label: t('Gray') },
              { value: 'monochrome', label: tc('expressionColor', 'Mono') },
            ]}
          />

          {(activeLayer.expressionColor || 'color') === 'monochrome' && (
            <div className="space-y-2">
              <ScrubSlider
                label={t('Threshold')}
                size="xs"
                min={1}
                max={255}
                step={1}
                defaultValue={128}
                value={activeLayer.monoThreshold ?? 128}
                onChange={(v) => onSetLayerMonoThreshold?.(activeLayer.id, Math.round(v))}
              />

              <div className="flex items-center justify-between text-[10px]">
                <span className="text-ui-muted">{t('Express')}</span>
                <div className="flex items-center gap-1">
                  <button
                    type="button"
                    onClick={() =>
                      onSetLayerMonoExpressMode?.(
                        activeLayer.id,
                        !(activeLayer.monoExpressBlack ?? true),
                        activeLayer.monoExpressWhite ?? true
                      )
                    }
                    className={`px-1.5 py-0.5 rounded-ui-xs border cursor-pointer transition-colors ${
                      (activeLayer.monoExpressBlack ?? true)
                        ? 'bg-ui-control-active text-ui-primary border-ui-default'
                        : 'bg-ui-input text-ui-muted border-ui-subtle hover:text-ui-primary'
                    }`}
                  >
                    {t('Black')}
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      onSetLayerMonoExpressMode?.(
                        activeLayer.id,
                        activeLayer.monoExpressBlack ?? true,
                        !(activeLayer.monoExpressWhite ?? true)
                      )
                    }
                    className={`px-1.5 py-0.5 rounded-ui-xs border cursor-pointer transition-colors ${
                      (activeLayer.monoExpressWhite ?? true)
                        ? 'bg-ui-control-active text-ui-primary border-ui-default'
                        : 'bg-ui-input text-ui-muted border-ui-subtle hover:text-ui-primary'
                    }`}
                  >
                    {t('White')}
                  </button>
                </div>
              </div>
            </div>
          )}

          {(activeLayer.expressionColor || 'color') !== 'color' && (
            <button
              type="button"
              onClick={() => onApplyExpressionColor?.(activeLayer.id)}
              className="w-full py-1 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-[10px] text-ui-secondary hover:text-ui-primary transition-colors cursor-pointer"
            >
              {t('Apply Expression Color')}
            </button>
          )}
        </Section>
      )}

      {canHaveBorder && stroke.enabled && (
        <Section title={t('Border Effect')}>
          <BorderEffectSettings stroke={stroke} lockTooltip={lockTooltip} onChange={updateStroke} />
        </Section>
      )}

      {hasColorEffects && activeLayer.toneEnabled && onSetToneSettings && (
        <Section title={t('Screentone')}>
          <ToneSettingsPanel
            value={activeLayer}
            onChange={(patch) => onSetToneSettings(activeLayer.id, patch)}
            onMovePattern={() =>
              toggleToneMove(activeLayer.id, (toneOffsetX, toneOffsetY, isPreview) =>
                onSetToneSettings(activeLayer.id, { toneOffsetX, toneOffsetY }, isPreview)
              )
            }
            isMovingPattern={movingToneLayerId === activeLayer.id}
          />
        </Section>
      )}

      {hasColorEffects && activeLayer.layerColorEnabled && (
        <Section title={t('Layer Tint')}>
          <div className="space-y-1.5" data-testid="layer-tint-controls">
            <div className="flex items-center justify-between text-[10px]">
              <span className="text-ui-muted">{t('Main')}</span>
              <input
                type="color"
                aria-label={t('Main')}
                value={currentMainTint}
                onChange={(e) => onSetLayerColor?.(activeLayer.id, e.target.value)}
                className="w-5 h-4 bg-transparent cursor-pointer"
              />
            </div>
            <div className="flex items-center justify-between text-[10px]">
              <span className="text-ui-muted">{t('Sub')}</span>
              <input
                type="color"
                aria-label={t('Sub')}
                value={currentSubTint}
                onChange={(e) => onSetLayerSubColor?.(activeLayer.id, e.target.value)}
                className="w-5 h-4 bg-transparent cursor-pointer"
              />
            </div>

            {/* Custom Layer Tint Swatches (Main / Sub pairs) */}
            <div className="space-y-1 pt-0.5" data-testid="layer-tint-swatches">
              <div className="flex items-center justify-between text-[10px]">
                <span className="text-ui-muted">{t('Swatches')}</span>
                <button
                  type="button"
                  data-testid="layer-tint-add-swatch"
                  disabled={currentPairExists}
                  onClick={() =>
                    handleAddLayerTintSwatch(currentMainTint, currentSubTint)
                  }
                  title={t('Add current colors as swatch')}
                  className="inline-flex items-center gap-0.5 px-1.5 py-0.5 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-[9.5px] text-ui-secondary hover:text-ui-primary disabled:opacity-45 disabled:cursor-default transition-colors cursor-pointer"
                >
                  <Plus className="w-2.5 h-2.5" />
                  <span>{t('Add')}</span>
                </button>
              </div>
              {layerTintSwatches.length > 0 && (
                <div className="flex flex-wrap items-center gap-1">
                  {layerTintSwatches.map((swatch) => {
                    const isActive = isSameTintSwatchPair(
                      swatch,
                      currentMainTint,
                      currentSubTint
                    );
                    const swatchTitle = `${t('Main')}: ${swatch.mainColor.toUpperCase()} / ${t('Sub')}: ${swatch.subColor.toUpperCase()}`;
                    return (
                      <div
                        key={swatch.id}
                        data-testid={`layer-tint-swatch-${swatch.id}`}
                        className={`group inline-flex items-center rounded-ui-xs border transition-colors ${
                          isActive
                            ? 'border-ui-accent bg-ui-control-hover ring-1 ring-ui-accent/50'
                            : 'border-ui-subtle bg-ui-control hover:border-ui-default'
                        }`}
                      >
                        <button
                          type="button"
                          data-testid={`layer-tint-swatch-apply-${swatch.id}`}
                          title={swatchTitle}
                          aria-label={swatchTitle}
                          aria-pressed={isActive}
                          onClick={() => {
                            onSetLayerColor?.(activeLayer.id, swatch.mainColor);
                            onSetLayerSubColor?.(activeLayer.id, swatch.subColor);
                          }}
                          className="flex items-center gap-1 pl-1 pr-0.5 py-0.5 cursor-pointer"
                        >
                          <span
                            className="w-4 h-3.5 rounded-[2px] border border-black/30 shrink-0"
                            style={{
                              background: `linear-gradient(135deg, ${swatch.mainColor} 50%, ${swatch.subColor} 50%)`,
                            }}
                          />
                        </button>
                        <button
                          type="button"
                          data-testid={`layer-tint-swatch-remove-${swatch.id}`}
                          title={t('Remove swatch')}
                          aria-label={t('Remove swatch')}
                          onClick={(e) => {
                            e.stopPropagation();
                            handleRemoveLayerTintSwatch(swatch.id);
                          }}
                          className="px-0.5 py-0.5 text-ui-muted hover:text-ui-danger transition-colors cursor-pointer"
                        >
                          <X className="w-2.5 h-2.5" />
                        </button>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            <button
              type="button"
              onClick={() => onApplyLayerColor?.(activeLayer.id)}
              className="w-full py-1 rounded-ui-xs bg-ui-control hover:bg-ui-control-hover border border-ui-subtle text-[10px] text-ui-secondary hover:text-ui-primary transition-colors cursor-pointer"
            >
              {t('Apply Tint')}
            </button>
          </div>
        </Section>
      )}
    </div>
  );
};
