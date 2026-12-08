import React, { useEffect, useMemo, useState } from 'react';
import { Users, Monitor, ArrowRight, X, Download, ExternalLink, Copy, Check } from 'lucide-react';
import { isTauriEnvironment } from '../hooks/useMultiplayer';
import {
  DEEP_LINK_SCHEME,
  ParsedCollabTarget,
  ParsedInviteLink,
  ParsedP2pInvite,
} from '../services/multiplayerService';
import { isImeComposing, useI18n } from '../i18n';

const WEBSITE_URL = 'https://praisesora.github.io/inkstudio/';
const RELEASES_LATEST_URL = 'https://github.com/praisesora/inkstudio/releases/latest';
const GITHUB_LATEST_API_URL = 'https://api.github.com/repos/praisesora/inkstudio/releases/latest';
const RELEASES_URL_PREFIX = 'https://github.com/praisesora/inkstudio/releases/';

function isP2pInvite(
  invite: ParsedCollabTarget | ParsedInviteLink
): invite is ParsedP2pInvite {
  return 'kind' in invite && invite.kind === 'p2p';
}

function buildDeepLinkForInvite(invite: ParsedCollabTarget | ParsedInviteLink): string {
  if (isP2pInvite(invite)) {
    const params = new URLSearchParams();
    params.set('code', invite.roomCode);
    if (invite.roomSecret) params.set('secret', invite.roomSecret);
    if (invite.roomName && invite.roomName !== invite.roomCode) {
      params.set('room', invite.roomName);
    }
    if (invite.signalingUrl) params.set('sig', invite.signalingUrl);
    return `${DEEP_LINK_SCHEME}//p2p?${params.toString()}`;
  }
  const tokenPart = invite.token ? `&token=${encodeURIComponent(invite.token)}` : '';
  const protoPart = invite.isSecure ? '&protocol=https' : '';
  return `${DEEP_LINK_SCHEME}//join?host=${encodeURIComponent(invite.host)}&port=${invite.port}&room=${encodeURIComponent(invite.roomName)}${tokenPart}${protoPart}`;
}

interface LatestReleaseTarget {
  version: string;
  url: string;
}

function detectVisitorOs(): 'windows' | 'macos' | 'linux' {
  const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
  const raw = (nav.userAgentData?.platform || navigator.platform || navigator.userAgent || '').toLowerCase();
  if (raw.includes('mac') || raw.includes('darwin')) return 'macos';
  if (raw.includes('linux') || raw.includes('x11')) return 'linux';
  return 'windows';
}

function pickBestReleaseAssetUrl(
  assets: unknown,
  os: 'windows' | 'macos' | 'linux'
): string | null {
  if (!Array.isArray(assets)) return null;
  let bestUrl: string | null = null;
  let bestScore = 999;

  for (const item of assets) {
    if (!item || typeof item !== 'object') continue;
    const name = String((item as { name?: unknown }).name || '');
    const url = String((item as { browser_download_url?: unknown }).browser_download_url || '');
    if (!name || !url.startsWith(RELEASES_URL_PREFIX)) continue;

    const lower = name.toLowerCase();
    if (
      lower === 'latest.json' ||
      lower.endsWith('.sig') ||
      lower.endsWith('.nsis.zip') ||
      lower.endsWith('.msi.zip') ||
      lower.endsWith('.app.tar.gz') ||
      lower.endsWith('.appimage.tar.gz')
    ) {
      continue;
    }

    let score = 999;
    if (os === 'windows') {
      if (lower.endsWith('.exe') && !lower.includes('portable')) score = 1;
      else if (lower.endsWith('.msi')) score = 2;
      else if (lower.endsWith('.zip') && lower.includes('portable')) score = 3;
    } else if (os === 'macos') {
      if (lower.endsWith('.dmg')) score = 1;
    } else if (os === 'linux') {
      if (lower.endsWith('.appimage')) score = 1;
      else if (lower.endsWith('.deb')) score = 2;
      else if (lower.endsWith('.rpm')) score = 3;
    }

    if (score < bestScore) {
      bestScore = score;
      bestUrl = url;
    }
  }

  return bestUrl;
}

interface WebLandingModalProps {
  invite: ParsedCollabTarget | ParsedInviteLink | null;
  onJoinInBrowser: (
    name: string,
    host: string,
    port: number,
    roomName: string,
    token?: string,
    isSecure?: boolean,
    persistName?: boolean
  ) => void;
  onJoinTargetInBrowser?: (
    name: string,
    target: ParsedCollabTarget,
    persistName?: boolean
  ) => void;
  onDismiss: () => void;
}

export const WebLandingModal: React.FC<WebLandingModalProps> = ({
  invite,
  onDismiss,
}) => {
  const { t } = useI18n();
  const [copied, setCopied] = useState(false);
  const [latestRelease, setLatestRelease] = useState<LatestReleaseTarget | null>(null);
  const isTauri = isTauriEnvironment();
  const isVisible = Boolean(invite) && !isTauri;

  const deepLink = useMemo(
    () => (invite ? buildDeepLinkForInvite(invite) : ''),
    [invite]
  );

  useEffect(() => {
    if (!isVisible) return;
    const handleKeyDown = (e: KeyboardEvent) => {
      if (isImeComposing(e)) return;
      if (e.key === 'Escape') {
        e.preventDefault();
        onDismiss();
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [isVisible, onDismiss]);

  // Automatically attempt to hand off to the installed Ink Studio desktop app
  useEffect(() => {
    if (!isVisible || !deepLink) return;
    const timer = window.setTimeout(() => {
      try {
        window.location.href = deepLink;
      } catch {
        // Ignore if browser blocks automatic protocol redirect
      }
    }, 60);
    return () => window.clearTimeout(timer);
  }, [isVisible, deepLink]);

  // Fetch latest GitHub release for one-click download fallback
  useEffect(() => {
    if (!isVisible || typeof fetch !== 'function') return;
    const controller = new AbortController();
    const timeoutId = window.setTimeout(() => controller.abort(), 6000);
    fetch(GITHUB_LATEST_API_URL, {
      headers: { Accept: 'application/vnd.github+json' },
      signal: controller.signal,
    })
      .then((res) => (res.ok ? res.json() : null))
      .then((data) => {
        if (!data || !data.tag_name) return;
        const version = String(data.tag_name);
        const assetUrl = pickBestReleaseAssetUrl(data.assets, detectVisitorOs());
        setLatestRelease({
          version,
          url: assetUrl || RELEASES_LATEST_URL,
        });
      })
      .catch(() => {
        // Fallback link points to GitHub latest releases page
      })
      .finally(() => window.clearTimeout(timeoutId));

    return () => {
      window.clearTimeout(timeoutId);
      controller.abort();
    };
  }, [isVisible]);

  // If running inside native Tauri app, don't show the web browser welcome banner
  if (!invite || isTauri) return null;

  const p2pMode = isP2pInvite(invite);
  const isSecureWs = !isP2pInvite(invite) && invite.isSecure;
  const hostDisplay = isP2pInvite(invite)
    ? `WebRTC P2P · ${invite.joinCode}`
    : `${invite.host}${
        invite.port && invite.port !== 443 && invite.port !== 80 ? `:${invite.port}` : ''
      }`;

  const handleOpenInApp = () => {
    if (!deepLink) return;
    window.location.href = deepLink;
  };

  const handleCopyInvite = async () => {
    try {
      await navigator.clipboard.writeText(window.location.href);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      // Clipboard API may be unavailable
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby="web-landing-modal-title"
      className="fixed inset-0 z-50 flex items-center justify-center bg-ui-overlay p-4 select-none"
      onClick={onDismiss}
    >
      <div
        onClick={(e) => e.stopPropagation()}
        className="w-full max-w-md rounded-ui-lg border border-ui-default bg-ui-panel shadow-ui-popover flex flex-col overflow-hidden text-xs text-ui-primary"
      >
        {/* Header */}
        <div className="h-10 px-4 flex items-center justify-between bg-ui-header border-b border-ui-subtle shrink-0">
          <div className="flex items-center gap-2 min-w-0">
            <Users className="w-3.5 h-3.5 text-ui-accent shrink-0" />
            <h2 id="web-landing-modal-title" className="text-xs font-medium text-ui-primary truncate">
              {t('Ink Studio Collab')}
            </h2>
          </div>
          <button
            type="button"
            onClick={onDismiss}
            className="w-6 h-6 rounded-ui-sm flex items-center justify-center text-ui-muted hover:text-ui-primary hover:bg-ui-control-hover transition-colors cursor-pointer shrink-0"
            title={t('Close (Esc)')}
            aria-label={t('Close connection dialog')}
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>

        {/* Body */}
        <div className="p-5 space-y-4">
          {/* Room Info Card */}
          <div className="rounded-ui-md border border-ui-subtle bg-ui-header p-3.5 space-y-1">
            <div className="flex items-center justify-between gap-2">
              <span className="text-[10px] uppercase tracking-wider text-ui-muted">
                {t('Connecting to Canvas')}
              </span>
              {(p2pMode || isSecureWs) && (
                <span className="font-ui-mono text-[10px] px-1.5 py-0.5 rounded-ui-xs bg-ui-control border border-ui-subtle text-ui-secondary">
                  {p2pMode ? 'WEBRTC · P2P' : 'HTTPS · WSS'}
                </span>
              )}
            </div>
            <div className="text-sm font-semibold text-ui-primary truncate" title={invite.roomName}>
              {invite.roomName}
            </div>
            <div
              className="text-[11px] text-ui-muted font-ui-mono tabular-nums truncate select-text"
              title={hostDisplay}
            >
              {t('Host: {host}', { host: hostDisplay })}
            </div>
          </div>

          <p className="text-[11px] text-ui-secondary leading-relaxed">
            {t(
              'Ink Studio uses a native GPU drawing engine and requires the desktop app to paint together.'
            )}
          </p>

          {/* Action Buttons */}
          <div className="space-y-2">
            <button
              type="button"
              onClick={handleOpenInApp}
              className="w-full min-h-[40px] flex items-center justify-between gap-2 rounded-ui-sm bg-ui-accent text-ui-accent-contrast hover:bg-ui-accent-hover px-3.5 py-2 text-xs font-medium transition-colors cursor-pointer"
            >
              <span className="flex items-center gap-2 min-w-0">
                <Monitor className="w-3.5 h-3.5 shrink-0" />
                <span className="truncate">{t('Open in Ink Studio App')}</span>
              </span>
              <ArrowRight className="w-3.5 h-3.5 shrink-0" />
            </button>

            <a
              href={latestRelease?.url || RELEASES_LATEST_URL}
              target="_blank"
              rel="noopener noreferrer"
              className="w-full flex items-center justify-between gap-2 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default px-3.5 py-2 text-xs font-medium text-ui-primary transition-colors"
            >
              <span className="flex items-center gap-2 min-w-0">
                <Download className="w-3.5 h-3.5 text-ui-accent shrink-0" />
                <span className="truncate">
                  {latestRelease
                    ? t('Download Ink Studio {version}', { version: latestRelease.version })
                    : t('Download Latest Release')}
                </span>
              </span>
              <ArrowRight className="w-3.5 h-3.5 text-ui-icon-muted shrink-0" />
            </a>

            <div className="grid grid-cols-2 gap-2">
              <a
                href={WEBSITE_URL}
                target="_blank"
                rel="noopener noreferrer"
                className="flex items-center justify-center gap-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default px-3 py-2 text-xs font-medium text-ui-secondary hover:text-ui-primary transition-colors"
              >
                <ExternalLink className="w-3.5 h-3.5 shrink-0" />
                <span className="truncate">{t('Visit Website')}</span>
              </a>

              <button
                type="button"
                onClick={() => void handleCopyInvite()}
                className="flex items-center justify-center gap-1.5 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default px-3 py-2 text-xs font-medium text-ui-secondary hover:text-ui-primary transition-colors cursor-pointer"
              >
                {copied ? (
                  <Check className="w-3.5 h-3.5 text-ui-success shrink-0" />
                ) : (
                  <Copy className="w-3.5 h-3.5 shrink-0" />
                )}
                <span className="truncate">{copied ? t('Copied!') : t('Copy Link')}</span>
              </button>
            </div>
          </div>
        </div>

        {/* Footer */}
        <div className="px-4 py-2.5 bg-ui-header border-t border-ui-subtle text-center">
          <span className="text-[10px] text-ui-muted">
            {t('Supports graphic tablets, stylus pressure, and real-time synchronization.')}
          </span>
        </div>
      </div>
    </div>
  );
};
