/** @jsxRuntime automatic */
import { CircleAlert, Megaphone, TriangleAlert, X } from "lucide-react";
import { useChatLocale } from "./ChatLocale";

export type AnnouncementTone = "info" | "warning" | "outage";

/**
 * An operator message. Hosts key dismissals by `id` and `revision`, so editing
 * a message (for example "resolved") shows it again to people who closed it.
 */
export interface Announcement {
  id: string;
  revision: number;
  tone: AnnouncementTone;
  title: string;
  body?: string;
  link?: { href: string; label: string };
}

const ICONS = { info: Megaphone, warning: TriangleAlert, outage: CircleAlert } as const;

export function AnnouncementBanner({ announcement, onDismiss }: { announcement: Announcement; onDismiss: () => void }) {
  const { t } = useChatLocale();
  const { tone, title, body, link } = announcement;
  const Icon = ICONS[tone];
  // Outages interrupt screen readers; news and slowdowns wait their turn.
  return <div role={tone === "outage" ? "alert" : "status"} data-announcement={tone} className="announcement-banner">
    <Icon size={15} strokeWidth={2} aria-hidden="true" className="announcement-icon" />
    <p className="announcement-text">
      <strong>{title}</strong>{body ? <> <span>{body}</span></> : null}
      {link ? <> <a href={link.href} target="_blank" rel="noopener noreferrer">{link.label}</a></> : null}
    </p>
    <button type="button" className="announcement-close" aria-label={t("notice.dismiss")} title={t("notice.dismiss")} onClick={onDismiss}>
      <X size={14} aria-hidden="true" />
    </button>
  </div>;
}
