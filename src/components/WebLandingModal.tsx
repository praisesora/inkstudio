import React, { useEffect, useState } from 'react';
import { Users, Globe, Monitor, ArrowRight, User, X } from 'lucide-react';
import { isTauriEnvironment } from '../hooks/useMultiplayer';
import {
  DEEP_LINK_SCHEME,
  ParsedCollabTarget,
  ParsedInviteLink,
  ParsedP2pInvite,
} from '../services/multiplayerService';
import { NICKNAME_CUSTOMIZED_STORAGE_KEY, NICKNAME_STORAGE_KEY } from '../types/settings';
import { safeLocalStorageSetItem } from '../utils/safeStorage';
import { isImeComposing, useI18n } from '../i18n';

function isP2pInvite(
  invite: ParsedCollabTarget | ParsedInviteLink
): invite is ParsedP2pInvite {
  return 'kind' in invite && invite.kind === 'p2p';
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
  onJoinInBrowser,
  onJoinTargetInBrowser,
  onDismiss,
}) => {
  const { t } = useI18n();
  const [userName, setUserName] = useState(() => {
    if (typeof window === 'undefined') return '';
    try {
      const customized = localStorage.getItem(NICKNAME_CUSTOMIZED_STORAGE_KEY) === '1';
      const saved = (localStorage.getItem(NICKNAME_STORAGE_KEY) || '').trim();
      return customized && saved && saved !== 'Guest' ? saved : '';
    } catch {
      return '';
    }
  });
  const isTauri = isTauriEnvironment();
  const isVisible = Boolean(invite) && !isTauri;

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

  // If running inside native Tauri app, don't show the web browser welcome banner
  if (!invite || isTauri) return null;

  const p2pMode = isP2pInvite(invite);
  const isSecureWs = !isP2pInvite(invite) && invite.isSecure;
  const trimmedName = userName.trim();
  const hostDisplay = isP2pInvite(invite)
    ? `WebRTC P2P · ${invite.joinCode}`
    : `${invite.host}${
        invite.port && invite.port !== 443 && invite.port !== 80 ? `:${invite.port}` : ''
      }`;

  const handleOpenInApp = () => {
    if (isP2pInvite(invite)) {
      const params = new URLSearchParams();
      params.set('code', invite.roomCode);
      if (invite.roomSecret) params.set('secret', invite.roomSecret);
      if (invite.roomName && invite.roomName !== invite.roomCode) {
        params.set('room', invite.roomName);
      }
      if (invite.signalingUrl) params.set('sig', invite.signalingUrl);
      window.location.href = `${DEEP_LINK_SCHEME}//p2p?${params.toString()}`;
      return;
    }
    const tokenPart = invite.token ? `&token=${encodeURIComponent(invite.token)}` : '';
    const protoPart = invite.isSecure ? '&protocol=https' : '';
    const deepLink = `${DEEP_LINK_SCHEME}//join?host=${encodeURIComponent(invite.host)}&port=${invite.port}&room=${encodeURIComponent(invite.roomName)}${tokenPart}${protoPart}`;
    window.location.href = deepLink;
  };

  const dispatchJoin = (name: string, persistName: boolean) => {
    if ('kind' in invite && onJoinTargetInBrowser) {
      onJoinTargetInBrowser(name, invite, persistName);
      return;
    }
    if (!isP2pInvite(invite)) {
      onJoinInBrowser(
        name,
        invite.host,
        invite.port,
        invite.roomName,
        invite.token,
        invite.isSecure,
        persistName
      );
    }
  };

  const handleJoinWithNickname = (e?: React.FormEvent) => {
    e?.preventDefault();
    if (!trimmedName) {
      handlePlayAsGuest();
      return;
    }
    safeLocalStorageSetItem(NICKNAME_STORAGE_KEY, trimmedName, 'artist name');
    safeLocalStorageSetItem(NICKNAME_CUSTOMIZED_STORAGE_KEY, '1', 'artist name flag');
    dispatchJoin(trimmedName, true);
  };

  const handlePlayAsGuest = () => {
    dispatchJoin('Guest', false);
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

          <form onSubmit={handleJoinWithNickname} className="space-y-4">
            {/* Name input */}
            <div className="space-y-1.5">
              <label
                htmlFor="web-landing-nickname"
                className="flex items-center justify-between text-[11px] font-medium text-ui-primary"
              >
                <span>{t('Choose a Nickname')}</span>
                <span className="font-normal text-ui-muted">{t('Optional')}</span>
              </label>
              <input
                id="web-landing-nickname"
                type="text"
                autoFocus
                maxLength={40}
                value={userName}
                onChange={(e) => setUserName(e.target.value)}
                onKeyDown={(e) => {
                  if (isImeComposing(e) && e.key === 'Enter') {
                    e.preventDefault();
                  }
                }}
                placeholder={t('Enter nickname...')}
                className="w-full rounded-ui-sm bg-ui-input border border-ui-default px-3 py-2 text-xs text-ui-primary placeholder:text-ui-muted/60 focus:border-ui-focus outline-none"
              />
            </div>

            {/* Action Buttons */}
            <div className="space-y-2">
              <button
                type="submit"
                className="w-full flex items-center justify-between gap-2 rounded-ui-sm bg-ui-accent text-ui-accent-contrast hover:bg-ui-accent-hover px-3.5 py-2 text-xs font-medium transition-colors cursor-pointer"
              >
                <span className="flex items-center gap-2 min-w-0">
                  <Globe className="w-3.5 h-3.5 shrink-0" />
                  <span className="truncate">
                    {trimmedName
                      ? t('Join as "{name}"', { name: trimmedName })
                      : t('Join in Browser')}
                  </span>
                </span>
                <ArrowRight className="w-3.5 h-3.5 shrink-0" />
              </button>

              <button
                type="button"
                onClick={handlePlayAsGuest}
                className="w-full flex items-center justify-between gap-2 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default px-3.5 py-2 text-xs font-medium text-ui-primary transition-colors cursor-pointer"
              >
                <span className="flex items-center gap-2">
                  <User className="w-3.5 h-3.5 text-ui-icon-muted" />
                  <span>{t('Play as Guest')}</span>
                </span>
                <ArrowRight className="w-3.5 h-3.5 text-ui-icon-muted" />
              </button>

              <button
                type="button"
                onClick={handleOpenInApp}
                className="w-full min-h-[44px] flex items-center justify-between gap-2 rounded-ui-sm bg-ui-control hover:bg-ui-control-hover border border-ui-default px-3.5 py-2 text-xs font-medium text-ui-secondary hover:text-ui-primary transition-colors cursor-pointer"
              >
                <span className="flex items-center gap-2">
                  <Monitor className="w-3.5 h-3.5 text-ui-accent" />
                  <span>{t('Open in Ink Studio App')}</span>
                </span>
                <ArrowRight className="w-3.5 h-3.5 text-ui-icon-muted" />
              </button>
            </div>
          </form>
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
