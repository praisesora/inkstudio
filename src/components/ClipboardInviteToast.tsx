import React from 'react';
import { Users, ArrowRight, X } from 'lucide-react';
import {
  ParsedCollabTarget,
  ParsedInviteLink,
  ParsedP2pInvite,
} from '../services/multiplayerService';
import { useI18n } from '../i18n';

function isP2pInvite(
  invite: ParsedCollabTarget | ParsedInviteLink
): invite is ParsedP2pInvite {
  return 'kind' in invite && invite.kind === 'p2p';
}

interface ClipboardInviteToastProps {
  invite: ParsedCollabTarget | ParsedInviteLink | null;
  onJoin: (
    host: string,
    port: number,
    roomName: string,
    token?: string,
    isSecure?: boolean
  ) => void;
  onJoinTarget?: (target: ParsedCollabTarget) => void;
  onDismiss: () => void;
}

export const ClipboardInviteToast: React.FC<ClipboardInviteToastProps> = ({
  invite,
  onJoin,
  onJoinTarget,
  onDismiss,
}) => {
  const { t } = useI18n();
  if (!invite) return null;

  const subtitle = isP2pInvite(invite)
    ? `WebRTC P2P · ${invite.joinCode}`
    : `${invite.host}${invite.port && invite.port !== 443 && invite.port !== 80 ? `:${invite.port}` : ''}`;

  const handleConnect = () => {
    if ('kind' in invite && onJoinTarget) {
      onJoinTarget(invite);
      return;
    }
    if (!isP2pInvite(invite)) {
      onJoin(invite.host, invite.port, invite.roomName, invite.token, invite.isSecure);
    }
  };

  return (
    <div
      role="status"
      aria-live="polite"
      className="fixed top-14 left-1/2 -translate-x-1/2 z-50 animate-in fade-in slide-in-from-top-4 duration-200 select-none"
    >
      <div className="flex items-center gap-3 rounded-ui-lg border border-ui-accent-border bg-ui-floating px-3.5 py-2.5 shadow-ui-popover text-ui-primary">
        <div className="flex items-center justify-center w-7 h-7 rounded-ui-md bg-ui-header border border-ui-subtle text-ui-accent shrink-0">
          <Users className="w-3.5 h-3.5" />
        </div>

        <div className="max-w-xs sm:max-w-sm min-w-0">
          <div className="flex items-center gap-1.5">
            <span className="text-[11px] font-semibold text-ui-primary">
              {t('Invitation Detected')}
            </span>
          </div>
          <div className="text-[11px] text-ui-secondary truncate">
            {t('Room: "{name}"', { name: invite.roomName })}
          </div>
          <div className="text-[10px] text-ui-muted font-ui-mono tabular-nums truncate">{subtitle}</div>
        </div>

        <div className="flex items-center gap-1.5 pl-1 shrink-0">
          <button
            type="button"
            onClick={handleConnect}
            className="flex items-center justify-center gap-1 min-h-[44px] min-w-[44px] rounded-ui-sm bg-ui-accent text-ui-accent-contrast hover:bg-ui-accent-hover px-3 py-1.5 text-xs font-medium transition-colors cursor-pointer"
          >
            <span>{t('Connect')}</span>
            <ArrowRight className="w-3.5 h-3.5" />
          </button>

          <button
            type="button"
            onClick={onDismiss}
            aria-label={t('Dismiss invitation')}
            title={t('Dismiss')}
            className="w-11 h-11 rounded-ui-sm flex items-center justify-center text-ui-muted hover:bg-ui-control-hover hover:text-ui-primary transition-colors cursor-pointer"
          >
            <X className="w-4 h-4" />
          </button>
        </div>
      </div>
    </div>
  );
};
