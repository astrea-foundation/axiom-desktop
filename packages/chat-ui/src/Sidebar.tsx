/** @jsxRuntime automatic */
import { isTemporaryThread } from "@axiom/chat-core/temporaryChat";
import { TemporaryChatBadge } from "./TemporaryChat";
import { useChatLocale } from "./ChatLocale";
import {
  DndContext,
  DragOverlay,
  PointerSensor,
  closestCenter,
  useDraggable,
  useDroppable,
  useSensor,
  useSensors,
  type DragEndEvent,
  type DragStartEvent,
} from "@dnd-kit/core";
import {
  ChevronDown,
  EllipsisVertical,
  Folder,
  FolderPlus,
  ImagePlay,
  PanelLeftClose,
  Plus,
  Search,
} from "lucide-react";
import { memo, useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { contextMenuTrigger, SidebarContextMenu, type SidebarMenuTarget } from "./SidebarContextMenu";
import { AccountMenu, type AccountMenuProps } from "./AccountMenu";
import { OverflowTitle } from "./OverflowTitle";
import { useChatHost } from "./ChatHost";
import type { AccountPresentation } from "@axiom/chat-core/account";
import type { Folder as FolderType, Thread } from "@axiom/chat-core/types";

interface SidebarProps {
  folders: FolderType[];
  threads: Thread[];
  activeThreadId: string | null;
  proxyActive?: boolean;
  showProxy?: boolean;
  welcomeActive: boolean;
  /** Composer mode replaces the chat with the media composer; the toggle shows only when the host supports it. */
  onOpenComposer?: () => void;
  /** Omit when the host renders the sidebar collapse button in its own top header row. */
  onCollapse?: () => void;
  onNewChat: () => void;
  onOpenProxy?: AccountMenuProps["onOpenProxy"];
  onOpenFeedback?: AccountMenuProps["onOpenFeedback"];
  onSelectThread: (id: string) => void;
  onCreateFolder: () => void;
  onToggleFolder: (id: string) => void;
  onRenameFolder: (id: string) => void;
  onRenameThread: (id: string) => void;
  onDeleteFolder: (id: string) => void;
  onDeleteThread: (id: string) => void;
  onMoveThread: (threadId: string, folderId: string | null) => void;
  account: AccountPresentation;
  onSignIn: () => void;
  onLogout: AccountMenuProps["onLogout"];
  onOpenSettings: AccountMenuProps["onOpenSettings"];
  onOpenBalance: AccountMenuProps["onOpenBalance"];
  onRefreshBalance: AccountMenuProps["onRefreshBalance"];
  billing: AccountMenuProps["billing"];
  accountId: string | null;
  connected: boolean;
  aboveAccount?: ReactNode;
}

const ThreadRow = memo(function ThreadRow({
  thread,
  active,
  nested,
  menuOpen,
  onSelectThread,
  onDeleteThread,
  onOpenMenu,
}: {
  thread: Thread;
  active: boolean;
  nested?: boolean;
  menuOpen: boolean;
  onSelectThread: (id: string) => void;
  onDeleteThread?: (id: string) => void;
  onOpenMenu: (target: SidebarMenuTarget | null) => void;
}) {
  const { t } = useChatLocale();
  const temporary = isTemporaryThread(thread.id);
  const { attributes, listeners, setNodeRef, isDragging } = useDraggable({
    id: `thread:${thread.id}`,
    disabled: temporary,
    data: { type: "thread", threadId: thread.id },
  });

  return (
    <div
      ref={setNodeRef}
      className={[
        "thread-row relative flex h-8 w-full items-center rounded-[9px] text-[13px] transition-colors",
        nested ? "pl-2" : "",
        active
          ? "bg-[var(--surface-tile)] text-[var(--color-text-primary)] shadow-glass-tile"
          : "text-[var(--color-text-secondary)] hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)]",
        isDragging ? "opacity-40" : "",
      ].join(" ")}
    >
      {temporary && onDeleteThread && <TemporaryChatBadge mode="row" onClick={() => onDeleteThread(thread.id)} />}
      <button
        type="button"
        onClick={() => onSelectThread(thread.id)}
        className="title-scroll-trigger flex h-full min-w-0 flex-1 items-center gap-2 rounded-[9px] px-2 text-left"
        {...listeners}
        {...(temporary ? {} : attributes)}
        data-thread-id={thread.id}
        aria-label={t(thread.status === "working" ? "sidebar.threadWorking" : thread.status === "unread" ? "sidebar.threadUnread" : "sidebar.threadViewed", { title: thread.title })}
        {...contextMenuTrigger("thread", thread.id, onOpenMenu)}
      >
        <OverflowTitle text={thread.title} className="flex-1" />
        <span className="flex h-[6px] w-[6px] shrink-0" data-thread-indicator aria-hidden="true">
          {thread.status !== "idle" ? <i className={`thread-dot${thread.status === "working" ? " thread-dot-working" : ""}`} /> : null}
        </span>
      </button>
      <button
        type="button"
        aria-label={t("sidebar.actionsFor", { title: thread.title })}
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        title={t("sidebar.threadActions")}
        className="thread-menu-trigger mr-1 grid h-7 w-7 shrink-0 place-items-center rounded-md text-[var(--color-text-secondary)] hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)] aria-expanded:bg-[var(--wash-hover)]"
        onClick={(event) => {
          const trigger = event.currentTarget;
          const { right, bottom } = trigger.getBoundingClientRect();
          onOpenMenu(menuOpen ? null : { kind: "thread", id: thread.id, trigger, x: right, y: bottom, fromMenuButton: true });
        }}
      >
        <EllipsisVertical size={16} aria-hidden="true" />
      </button>
    </div>
  );
});

const EMPTY_FOLDER_THREADS: Thread[] = [];

const FolderBlock = memo(function FolderBlock({
  folder,
  threads,
  forceExpanded = false,
  activeThreadId,
  menuThreadId,
  menuFolderId,
  hideEmptyHint = false,
  onToggleFolder,
  onSelectThread,
  onOpenMenu,
}: {
  folder: FolderType;
  threads: Thread[];
  forceExpanded?: boolean;
  activeThreadId: string | null;
  menuThreadId?: string;
  menuFolderId?: string;
  hideEmptyHint?: boolean;
  onToggleFolder: (id: string) => void;
  onSelectThread: (id: string) => void;
  onOpenMenu: (target: SidebarMenuTarget | null) => void;
}) {
  const { t } = useChatLocale();
  const collapsed = forceExpanded ? false : folder.collapsed;
  const folderMenuOpen = menuFolderId === folder.id;
  const { setNodeRef, isOver } = useDroppable({
    id: `folder:${folder.id}`,
    data: { type: "folder", folderId: folder.id },
  });

  return (
    <div
      ref={setNodeRef}
      className={[
        "rounded-lg",
        isOver ? "bg-[var(--color-cherry-glow)] ring-1 ring-[var(--color-border-accent)]" : "",
      ].join(" ")}
    >
      <div className="thread-row group relative flex items-center rounded-lg">
        <button
          type="button"
          onClick={() => onToggleFolder(folder.id)}
          data-folder-id={folder.id}
          {...contextMenuTrigger("folder", folder.id, onOpenMenu)}
          className="folder-row-button title-scroll-trigger flex min-w-0 flex-1 items-center gap-2 rounded-lg px-2 py-1.5 text-left text-[12.5px] text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)]"
        >
          <ChevronDown
            size={14}
            className={`shrink-0 transition-transform ${collapsed ? "-rotate-90" : ""}`}
          />
          <Folder size={14} className="shrink-0 text-[var(--color-text-tertiary)]" />
          <OverflowTitle text={folder.name} className="flex-1" />
        </button>
        <button
          type="button"
          aria-label={t("sidebar.actionsFor", { title: folder.name })}
          aria-haspopup="menu"
          aria-expanded={folderMenuOpen}
          title={t("sidebar.folderActions")}
          className="thread-menu-trigger mr-1 grid h-7 w-7 shrink-0 place-items-center rounded-md text-[var(--color-text-secondary)] hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)] aria-expanded:bg-[var(--wash-hover)]"
          onClick={(event) => {
            const trigger = event.currentTarget;
            const { right, bottom } = trigger.getBoundingClientRect();
            onOpenMenu(folderMenuOpen ? null : { kind: "folder", id: folder.id, trigger, x: right, y: bottom, fromMenuButton: true });
          }}
        >
          <EllipsisVertical size={15} aria-hidden="true" />
        </button>
      </div>
      {!collapsed ? (
        <div className="ml-3 pl-1 pb-1">
          {threads.length === 0 ? (
            hideEmptyHint ? null : (
              <div className="px-3 py-1.5 text-[11.5px] text-[var(--color-text-muted)]">
                {t("sidebar.emptyFolder")}
              </div>
            )
          ) : (
            threads.map((thread) => (
              <ThreadRow
                key={thread.id}
                thread={thread}
                nested
                active={thread.id === activeThreadId}
                menuOpen={thread.id === menuThreadId}
                onSelectThread={onSelectThread}
                onOpenMenu={onOpenMenu}
              />
            ))
          )}
        </div>
      ) : null}
    </div>
  );
});

export const Sidebar = memo(function Sidebar({
  folders,
  threads,
  activeThreadId,
  proxyActive = false,
  showProxy = true,
  welcomeActive,
  onOpenComposer,
  onCollapse,
  onNewChat,
  onOpenProxy,
  onOpenFeedback,
  onSelectThread,
  onCreateFolder,
  onToggleFolder,
  onRenameFolder,
  onRenameThread,
  onDeleteFolder,
  onDeleteThread,
  onMoveThread,
  account,
  onSignIn,
  onLogout,
  onOpenSettings,
  onOpenBalance,
  onRefreshBalance,
  billing,
  accountId,
  connected,
  aboveAccount,
}: SidebarProps) {
  const [query, setQuery] = useState("");
  const [activeDragId, setActiveDragId] = useState<string | null>(null);
  const sensors = useSensors(
    useSensor(PointerSensor, {
      activationConstraint: { distance: 8 },
    }),
  );

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return threads;
    return threads.filter((thread) => thread.title.toLowerCase().includes(q));
  }, [query, threads]);

  const { loose, byFolder } = useMemo(() => {
    const looseList: Thread[] = [];
    const grouped = new Map<string, Thread[]>();
    for (const thread of filtered) {
      if (thread.folderId === null) {
        looseList.push(thread);
      } else {
        let list = grouped.get(thread.folderId);
        if (!list) {
          list = [];
          grouped.set(thread.folderId, list);
        }
        list.push(thread);
      }
    }
    return { loose: looseList, byFolder: grouped };
  }, [filtered]);
  const draggingThread = activeDragId
    ? threads.find((thread) => `thread:${thread.id}` === activeDragId)
    : undefined;

  const onDragStart = (event: DragStartEvent) => {
    setActiveDragId(String(event.active.id));
  };

  const onDragEnd = (event: DragEndEvent) => {
    setActiveDragId(null);
    const overId = event.over?.id ? String(event.over.id) : null;
    const activeId = String(event.active.id);
    if (!overId || !activeId.startsWith("thread:")) return;
    const threadId = activeId.slice("thread:".length);
    if (overId === "folder:loose") {
      onMoveThread(threadId, null);
      return;
    }
    if (overId.startsWith("folder:")) {
      onMoveThread(threadId, overId.slice("folder:".length));
    }
  };

  return (
    <DndContext
      sensors={sensors}
      collisionDetection={closestCenter}
      onDragStart={onDragStart}
      onDragEnd={onDragEnd}
      onDragCancel={() => setActiveDragId(null)}
    >
      <SidebarFrame
        folders={folders}
        filtered={filtered}
        loose={loose}
        byFolder={byFolder}
        query={query}
        setQuery={setQuery}
        activeThreadId={activeThreadId}
        proxyActive={proxyActive}
        showProxy={showProxy}
        welcomeActive={welcomeActive}
        onOpenComposer={onOpenComposer}
        draggingThread={draggingThread}
        onCollapse={onCollapse}
        onNewChat={onNewChat}
        onOpenProxy={onOpenProxy}
        onOpenFeedback={onOpenFeedback}
        onSelectThread={onSelectThread}
        onCreateFolder={onCreateFolder}
        onToggleFolder={onToggleFolder}
        onRenameFolder={onRenameFolder}
        onRenameThread={onRenameThread}
        onDeleteFolder={onDeleteFolder}
        onDeleteThread={onDeleteThread}
        account={account}
        onSignIn={onSignIn}
        onLogout={onLogout}
        onOpenSettings={onOpenSettings}
        onOpenBalance={onOpenBalance}
        onRefreshBalance={onRefreshBalance}
        billing={billing}
        accountId={accountId}
        connected={connected}
        aboveAccount={aboveAccount}
      />
    </DndContext>
  );
});

function SidebarFrame({
  folders,
  filtered,
  loose,
  byFolder,
  query,
  setQuery,
  activeThreadId,
  proxyActive,
  showProxy,
  welcomeActive,
  onOpenComposer,
  draggingThread,
  onCollapse,
  onNewChat,
  onOpenProxy,
  onOpenFeedback,
  onSelectThread,
  onCreateFolder,
  onToggleFolder,
  onRenameFolder,
  onRenameThread,
  onDeleteFolder,
  onDeleteThread,
  account,
  onSignIn,
  onLogout,
  onOpenSettings,
  onOpenBalance,
  onRefreshBalance,
  billing,
  accountId,
  connected,
  aboveAccount,
}: {
  folders: FolderType[];
  filtered: Thread[];
  loose: Thread[];
  byFolder: Map<string, Thread[]>;
  query: string;
  setQuery: (value: string) => void;
  activeThreadId: string | null;
  proxyActive: boolean;
  welcomeActive: boolean;
  onOpenComposer?: () => void;
  showProxy: boolean;
  draggingThread: Thread | undefined;
  onCollapse?: () => void;
  onNewChat: () => void;
  onOpenProxy?: AccountMenuProps["onOpenProxy"];
  onOpenFeedback?: AccountMenuProps["onOpenFeedback"];
  onSelectThread: (id: string) => void;
  onCreateFolder: () => void;
  onToggleFolder: (id: string) => void;
  onRenameFolder: (id: string) => void;
  onRenameThread: (id: string) => void;
  onDeleteFolder: (id: string) => void;
  onDeleteThread: (id: string) => void;
  account: AccountPresentation;
  onSignIn: () => void;
  onLogout: AccountMenuProps["onLogout"];
  onOpenSettings: AccountMenuProps["onOpenSettings"];
  onOpenBalance: AccountMenuProps["onOpenBalance"];
  onRefreshBalance: AccountMenuProps["onRefreshBalance"];
  billing: AccountMenuProps["billing"];
  accountId: string | null;
  connected: boolean;
  aboveAccount?: ReactNode;
}) {
  const { t } = useChatLocale();
  const { setNodeRef: setLooseRef, isOver: looseOver } = useDroppable({
    id: "folder:loose",
    data: { type: "loose" },
  });
  const { isMac = false, fullScreen = false, trafficLightInsetClass: MAC_TRAFFIC_LIGHT_INSET_CLASS = "" } = useChatHost().chrome ?? {};
  const trafficLightInset = isMac && !fullScreen;
  const [menu, setMenu] = useState<SidebarMenuTarget | null>(null);
  const menuThreadId = menu?.kind === "thread" && menu.fromMenuButton ? menu.id : undefined;
  const menuFolderId = menu?.kind === "folder" && menu.fromMenuButton ? menu.id : undefined;
  const hasQuery = query.trim().length > 0;
  const closeMenu = useCallback(() => setMenu(null), []);
  // A menu must never outlive its row (search, deletion, collapse, or account switch).
  useEffect(() => {
    if (menu && (!menu.trigger.isConnected || menu.trigger.closest("[inert]"))) closeMenu();
  });
  useEffect(closeMenu, [account.kind, account.title, account.detail, query, closeMenu]);

  return (
    <>
      <aside className="relative flex h-full w-full shrink-0 flex-col bg-transparent">
        {/* macOS reserves a dedicated chrome row beside the traffic lights. */}
        {isMac ? (
          <div
            className={[
              "drag-region flex h-10 shrink-0 items-center justify-end pr-2",
              trafficLightInset ? MAC_TRAFFIC_LIGHT_INSET_CLASS : "pl-3",
            ].join(" ")}
          >
            {onCollapse ? (
              <button
                type="button"
                onClick={onCollapse}
                className="no-drag rounded-md p-1.5 text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--color-bg-surface-hover)] hover:text-[var(--color-text-secondary)]"
                aria-label={t("sidebar.collapse")}
              >
                <PanelLeftClose size={16} />
              </button>
            ) : null}
          </div>
        ) : null}

        <nav className={`no-drag flex flex-col gap-2 px-3 pb-2 ${isMac ? "pt-1" : "pt-2"}`}>
          <div className="flex items-center gap-1.5">
            <button
              type="button"
              onClick={onNewChat}
              aria-current={welcomeActive ? "page" : undefined}
              className={[
                "sidebar-new-thread flex h-[34px] min-w-0 flex-1 items-center gap-2 rounded-[10px] px-2.5 text-[13px] font-medium transition-[background-color,color,box-shadow] duration-150",
                welcomeActive
                  ? "bg-[var(--surface-tile)] text-[var(--color-text-primary)] shadow-glass-tile"
                  : "bg-[var(--surface-button-secondary)] text-[var(--color-text-primary)] shadow-[0_0_0_1px_var(--color-border-strong),0_1px_2px_var(--shade-xs),inset_0_1px_0_var(--glass-inset-soft)] hover:bg-[var(--surface-button-secondary-hover)] hover:shadow-[0_0_0_1px_var(--border-hover),0_2px_4px_var(--shade-xs),inset_0_1px_0_var(--glass-inset)]",
              ].join(" ")}
            >
              <Plus size={15} strokeWidth={2.2} className="shrink-0 text-[var(--color-text-secondary)]" aria-hidden="true" />
              <span>{t("sidebar.newThread")}</span>
            </button>
            {!isMac && onCollapse ? (
              <button
                type="button"
                onClick={onCollapse}
                className="sidebar-icon-button flex h-[34px] w-[34px] shrink-0 items-center justify-center rounded-[10px] text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)]"
                aria-label={t("sidebar.collapse")}
              >
                <PanelLeftClose size={16} />
              </button>
            ) : null}
          </div>

          {onOpenComposer ? (
            <button
              type="button"
              onClick={onOpenComposer}
              data-composer-mode-toggle
              title={t("sidebar.composerModeHint")}
              className="sidebar-mode-toggle group flex h-8 w-full items-center gap-2 rounded-[9px] px-2.5 text-[13px] text-[var(--color-text-secondary)] transition-colors hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)]"
            >
              <ImagePlay size={15} className="shrink-0 text-[var(--color-text-tertiary)] transition-colors group-hover:text-[var(--color-text-primary)]" aria-hidden="true" />
              <span>{t("sidebar.composerMode")}</span>
            </button>
          ) : null}

          <div className="border-t border-[var(--color-border)] pt-2.5">
            <div className="flex h-8 w-full items-center gap-2 rounded-[8px] border border-[var(--color-border)] bg-[var(--color-bg-input)] px-2.5 transition-[border-color,box-shadow] hover:border-[var(--border-hover)] focus-within:border-[var(--color-border-accent)] focus-within:shadow-[0_0_0_3px_var(--ring-focus-halo)]">
              <Search size={14} className="shrink-0 text-[var(--color-text-tertiary)]" aria-hidden="true" />
              <input
                value={query}
                onChange={(event) => setQuery(event.target.value)}
                placeholder={t("sidebar.search")}
                className="w-full bg-transparent text-[13px] text-[var(--color-text-primary)] outline-none placeholder:text-[var(--color-text-muted)]"
              />
            </div>
          </div>
        </nav>

        <div className="no-drag min-h-0 flex-1 overflow-y-auto px-3 pb-2 pt-2">
          <div className="mb-1.5 flex items-center justify-between px-2">
            <span className="ax-label">{t("sidebar.threads")}</span>
            <button
              type="button"
              onClick={onCreateFolder}
              className="sidebar-icon-button -mr-1 flex h-6 w-6 shrink-0 items-center justify-center rounded-md text-[var(--color-text-tertiary)] transition-colors hover:bg-[var(--wash-hover)] hover:text-[var(--color-text-primary)]"
              title={t("sidebar.newFolder")}
              aria-label={t("sidebar.newFolder")}
            >
              <FolderPlus size={14} aria-hidden="true" />
            </button>
          </div>
          {account.kind === "starting" && filtered.length === 0 && !query ? <p className="px-2 py-2 text-[12px] leading-5 text-[var(--color-text-secondary)]">{t("sidebar.waiting")}</p> : null}
          {folders.map((folder) => {
            const folderThreads = byFolder.get(folder.id) ?? EMPTY_FOLDER_THREADS;
            return (
              <FolderBlock
                key={folder.id}
                folder={folder}
                forceExpanded={hasQuery && folderThreads.length > 0}
                threads={folderThreads}
                activeThreadId={activeThreadId}
                menuThreadId={menuThreadId}
                menuFolderId={menuFolderId}
                hideEmptyHint={hasQuery}
                onToggleFolder={onToggleFolder}
                onSelectThread={onSelectThread}
                onOpenMenu={setMenu}
              />
            );
          })}

          <div
            ref={setLooseRef}
            className={[
              "flex flex-col gap-0.5 rounded-lg",
              looseOver ? "bg-[var(--color-cherry-glow)]" : "",
            ].join(" ")}
          >
            {loose.map((thread) => (
              <ThreadRow
                key={thread.id}
                thread={thread}
                active={thread.id === activeThreadId && !proxyActive}
                menuOpen={thread.id === menuThreadId}
                onSelectThread={onSelectThread}
                onDeleteThread={onDeleteThread}
                onOpenMenu={setMenu}
              />
            ))}
            {filtered.length === 0 && query ? (
              <div className="px-3 pt-6 text-[12.5px] text-[var(--color-text-tertiary)]">
                {t("sidebar.noMatches", { query })}
              </div>
            ) : null}
          </div>
        </div>

        {aboveAccount}
        <div className="no-drag shrink-0 px-2 py-2">
          <AccountMenu account={account} accountId={accountId} connected={connected} billing={billing}
            onSignIn={onSignIn} onLogout={onLogout} onOpenSettings={onOpenSettings} onOpenBalance={onOpenBalance}
            onOpenProxy={showProxy ? onOpenProxy : undefined} onOpenFeedback={onOpenFeedback} onRefreshBalance={onRefreshBalance} />
        </div>
      </aside>
      {menu ? <SidebarContextMenu
        target={menu}
        onClose={closeMenu}
        onRename={() => menu.kind === "thread" ? onRenameThread(menu.id) : onRenameFolder(menu.id)}
        onDelete={() => menu.kind === "thread" ? onDeleteThread(menu.id) : onDeleteFolder(menu.id)}
      /> : null}

      <DragOverlay>
        {draggingThread ? (
          <div className="glass-panel-solid shadow-glass-pop rounded-[8px] px-3 py-1.5 text-[13px] text-[var(--color-text-primary)]">
            {draggingThread.title}
          </div>
        ) : null}
      </DragOverlay>
    </>
  );
}
