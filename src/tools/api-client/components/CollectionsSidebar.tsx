import {
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
  type KeyboardEvent,
  type ReactNode,
} from 'react'
import { useApiStore } from '@/stores/api.store'
import type { ApiCollection, ApiRequest, HistoryEntry, ResourceFolder } from '@/types/models'
import {
  CaretDownIcon,
  CaretRightIcon,
  ClockCounterClockwiseIcon,
  DotsThreeVerticalIcon,
  DownloadSimpleIcon,
  MagnifyingGlassIcon,
  PencilSimpleIcon,
  PlayIcon,
  StopIcon,
  TrayIcon,
  TrashIcon,
  UploadSimpleIcon,
} from '@phosphor-icons/react'
import { Button } from '@/components/shared/Button'
import { httpMethodTextClass } from '@/lib/http-method'
import { SectionLabel } from '@/components/shared/SectionLabel'
import { Input } from '@/components/shared/Input'
import { EmptyState } from '@/components/shared/EmptyState'
import { ConfirmDialog } from './ConfirmDialog'
import { SearchInput } from '@/components/shared/SearchInput'
import { MasterDetailLayout } from '@/components/shared/MasterDetailLayout'
import { ResourceFolderTree } from '@/components/shared/ResourceFolderTree'
import { TrashDialog, type TrashEntry } from '@/components/shared/TrashDialog'
import { useFoldersStore } from '@/stores/folders.store'
import { descendantFolderIds, foldersForKind } from '@/lib/resource-folders'

type Props = {
  activeRequestId: string | null
  onSelect: (req: ApiRequest) => void
  onLoadFromHistory?: (entry: HistoryEntry) => void
  onImport?: () => void
  onExport?: () => void
  onRunCollection?: (collection: ApiCollection) => void
  onCancelCollection?: () => void
  collectionRun?: {
    collectionId: string
    running: boolean
    results: Record<string, { status: 'running' | 'passed' | 'failed'; detail: string }>
  } | null
  /** Collapsed state. ApiClient's own toolbar owns the toggle, so no toggle is rendered here. */
  open?: boolean
  /** Forwarded from the layout: the pane has been overridden shut for want of room. */
  onCrampedChange?: (cramped: boolean) => void
  showWhenCramped?: boolean
  onCloseCramped?: () => void
  /** The request/response side. This component renders the shared master–detail shell because
   *  the sidebar heading's one action (new collection) needs sidebar-local state to work. */
  children: ReactNode
}

/** `root` lists the actions; `move` swaps the same popup over to collection targets. */
type MenuState = {
  reqId: string
  x: number
  y: number
  view: 'root' | 'move'
}

const MENU_WIDTH = 190
const MENU_MAX_HEIGHT = 260

function clampToViewport(x: number, y: number): { x: number; y: number } {
  const maxX = Math.max(8, window.innerWidth - MENU_WIDTH - 8)
  const maxY = Math.max(8, window.innerHeight - MENU_MAX_HEIGHT - 8)
  return { x: Math.min(x, maxX), y: Math.min(y, maxY) }
}

function matchesQuery(request: ApiRequest, needle: string): boolean {
  return (
    request.name.toLowerCase().includes(needle) ||
    request.url.toLowerCase().includes(needle) ||
    request.method.toLowerCase().includes(needle)
  )
}

export function CollectionsSidebar({
  activeRequestId,
  onSelect,
  onLoadFromHistory,
  onImport,
  onExport,
  onRunCollection,
  onCancelCollection,
  collectionRun,
  open = true,
  onCrampedChange,
  showWhenCramped,
  onCloseCramped,
  children,
}: Props) {
  const requestRowsId = useId()
  const collections = useApiStore((s) => s.collections)
  const requests = useApiStore((s) => s.requests)
  const trashedRequests = useApiStore((s) => s.trashedRequests)
  const requestHistory = useApiStore((s) => s.requestHistory)
  const updateCollection = useApiStore((s) => s.updateCollection)
  const createRequest = useApiStore((s) => s.createRequest)
  const updateRequest = useApiStore((s) => s.updateRequest)
  const deleteRequest = useApiStore((s) => s.deleteRequest)
  const restoreRequest = useApiStore((s) => s.restoreRequest)
  const permanentlyDeleteRequest = useApiStore((s) => s.permanentlyDeleteRequest)
  const refreshApi = useApiStore((s) => s.refresh)
  const folders = useFoldersStore((s) => s.folders)
  const trashedFolders = useFoldersStore((s) => s.trashedFolders)
  const createFolder = useFoldersStore((s) => s.create)
  const updateFolder = useFoldersStore((s) => s.update)
  const moveFolder = useFoldersStore((s) => s.move)
  const trashFolder = useFoldersStore((s) => s.trash)
  const restoreFolder = useFoldersStore((s) => s.restore)
  const permanentlyDeleteFolder = useFoldersStore((s) => s.permanentlyDelete)
  const emptyFolderTrash = useFoldersStore((s) => s.emptyTrash)
  const refreshFolders = useFoldersStore((s) => s.refresh)

  const [search, setSearch] = useState('')
  const [collapsedCols, setCollapsedCols] = useState<Set<string>>(new Set())
  const [expandedHistory, setExpandedHistory] = useState(false)
  const [selectedFolderId, setSelectedFolderId] = useState<string | null>(null)
  const [folderTrashCandidate, setFolderTrashCandidate] = useState<ResourceFolder | null>(null)
  const [folderTrashError, setFolderTrashError] = useState(false)
  const [trashOpen, setTrashOpen] = useState(false)

  // Inline collection rename state
  const [editingColId, setEditingColId] = useState<string | null>(null)
  const [editingColName, setEditingColName] = useState('')
  const renameInputRef = useRef<HTMLInputElement>(null)

  const [menu, setMenu] = useState<MenuState | null>(null)
  const menuRef = useRef<HTMLDivElement>(null)
  const menuTriggerRef = useRef<HTMLElement | null>(null)

  const [pendingRequestDelete, setPendingRequestDelete] = useState<ApiRequest | null>(null)
  const [requestTrashError, setRequestTrashError] = useState(false)

  const needle = search.trim().toLowerCase()
  const apiFolders = useMemo(() => foldersForKind(folders, 'apiRequests'), [folders])
  const trashedApiFolders = useMemo(
    () => foldersForKind(trashedFolders, 'apiRequests'),
    [trashedFolders]
  )
  const trashEntries = useMemo<TrashEntry[]>(() => {
    const trashedFolderIds = new Set(trashedApiFolders.map((folder) => folder.id))
    const folderEntries = trashedApiFolders
      .filter((folder) => !folder.parentId || !trashedFolderIds.has(folder.parentId))
      .map((folder) => ({
        id: folder.id,
        name: folder.name,
        detail: 'Collection and its requests',
        type: 'folder' as const,
      }))
    const requestEntries = trashedRequests
      .filter((request) => !request.collectionId || !trashedFolderIds.has(request.collectionId))
      .map((request) => ({
        id: request.id,
        name: request.name,
        detail: `${request.method} ${request.url}`,
        type: 'item' as const,
      }))
    return [...folderEntries, ...requestEntries]
  }, [trashedApiFolders, trashedRequests])
  const selectedFolderIds = useMemo(
    () => (selectedFolderId ? descendantFolderIds(apiFolders, selectedFolderId) : null),
    [apiFolders, selectedFolderId]
  )
  const folderCounts = useMemo(() => {
    const counts = new Map<string, number>()
    for (const request of requests) {
      const folderId = request.collectionId ?? 'api-requests-inbox'
      counts.set(folderId, (counts.get(folderId) ?? 0) + 1)
    }
    return counts
  }, [requests])

  const grouped = useMemo(() => {
    return collections
      .filter((col) => !selectedFolderIds || selectedFolderIds.has(col.id))
      .map((col) => {
        const all = requests.filter((r) => r.collectionId === col.id)
        const matched = needle ? all.filter((r) => matchesQuery(r, needle)) : all
        const collectionMatches = needle ? col.name.toLowerCase().includes(needle) : true
        return {
          col,
          reqs: collectionMatches && matched.length === 0 ? all : matched,
          total: all.length,
        }
      })
      .filter(
        ({ col, reqs }) => !needle || reqs.length > 0 || col.name.toLowerCase().includes(needle)
      )
  }, [collections, requests, needle, selectedFolderIds])

  const unassigned = useMemo(() => {
    const all = requests.filter(
      (r) => !r.collectionId && (!selectedFolderIds || selectedFolderIds.has('api-requests-inbox'))
    )
    return needle ? all.filter((r) => matchesQuery(r, needle)) : all
  }, [requests, needle, selectedFolderIds])

  // Flattened list of the request rows the user can actually see, in visual
  // order — the roving arrow-key navigation walks this, not the raw store list.
  const visibleRequestIds = useMemo(() => {
    const ids: string[] = []
    for (const { col, reqs } of grouped) {
      if (needle || !collapsedCols.has(col.id)) ids.push(...reqs.map((r) => r.id))
    }
    ids.push(...unassigned.map((r) => r.id))
    return ids
  }, [grouped, unassigned, collapsedCols, needle])

  useEffect(() => {
    if (editingColId) renameInputRef.current?.focus()
  }, [editingColId])

  // Close the menu on an outside press
  useEffect(() => {
    if (!menu) return
    const handler = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setMenu(null)
    }
    document.addEventListener('mousedown', handler)
    return () => document.removeEventListener('mousedown', handler)
  }, [menu])

  // Move focus into the menu when it opens so it is operable from the keyboard.
  useEffect(() => {
    if (!menu) return
    const first = menuRef.current?.querySelector<HTMLElement>('[role="menuitem"]')
    first?.focus()
  }, [menu])

  const closeMenu = useCallback((restoreFocus = true) => {
    setMenu(null)
    if (restoreFocus && menuTriggerRef.current?.isConnected) menuTriggerRef.current.focus()
  }, [])

  const toggleCol = (id: string) => {
    setCollapsedCols((prev) => {
      const next = new Set(prev)
      if (next.has(id)) next.delete(id)
      else next.add(id)
      return next
    })
  }

  const startRename = (col: ApiCollection) => {
    setEditingColId(col.id)
    setEditingColName(col.name)
  }

  const commitRename = async (col: ApiCollection) => {
    const trimmed = editingColName.trim()
    if (trimmed && trimmed !== col.name) {
      await updateCollection({ ...col, name: trimmed })
      await refreshFolders()
    }
    setEditingColId(null)
  }

  const openMenu = (trigger: HTMLElement, reqId: string, x: number, y: number) => {
    menuTriggerRef.current = trigger
    setMenu({ reqId, view: 'root', ...clampToViewport(x, y) })
  }

  const handleDuplicate = async (reqId: string) => {
    closeMenu()
    const req = requests.find((r) => r.id === reqId)
    if (!req) return
    await createRequest({
      name: `Copy of ${req.name}`,
      method: req.method,
      url: req.url,
      headers: req.headers,
      ...(req.sensitiveQueryParams ? { sensitiveQueryParams: req.sensitiveQueryParams } : {}),
      body: req.body,
      bodyMode: req.bodyMode,
      auth: req.auth,
      collectionId: req.collectionId,
    })
  }

  const handleAssignCollection = async (reqId: string, collectionId: string | null) => {
    closeMenu()
    const req = requests.find((r) => r.id === reqId)
    if (!req) return
    await updateRequest({ ...req, collectionId })
  }

  const handleMenuKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.key === 'Escape') {
      e.preventDefault()
      closeMenu()
      return
    }
    if (e.key === 'Tab') {
      closeMenu()
      return
    }
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return

    e.preventDefault()
    const items = Array.from(
      menuRef.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? []
    )
    if (items.length === 0) return
    const index = items.indexOf(document.activeElement as HTMLElement)
    const next = e.key === 'ArrowDown' ? index + 1 : index - 1
    items[(next + items.length) % items.length]?.focus()
  }

  const handleRowKeyDown = (e: KeyboardEvent<HTMLElement>, reqId: string) => {
    const index = visibleRequestIds.indexOf(reqId)
    if (index < 0) return
    let nextIndex: number | null = null
    if (e.key === 'ArrowDown') nextIndex = Math.min(visibleRequestIds.length - 1, index + 1)
    if (e.key === 'ArrowUp') nextIndex = Math.max(0, index - 1)
    if (e.key === 'Home') nextIndex = 0
    if (e.key === 'End') nextIndex = visibleRequestIds.length - 1

    if (nextIndex !== null) {
      if (nextIndex === index) return
      e.preventDefault()
      document.getElementById(`${requestRowsId}-request-${visibleRequestIds[nextIndex]}`)?.focus()
      return
    }

    if (e.key === 'Delete' || e.key === 'Backspace') {
      const req = requests.find((r) => r.id === reqId)
      if (!req) return
      e.preventDefault()
      setPendingRequestDelete(req)
    }
  }

  const handleTrashFolder = async () => {
    if (!folderTrashCandidate) return
    setFolderTrashError(false)
    try {
      await trashFolder(folderTrashCandidate.id)
      await refreshApi()
      setSelectedFolderId(null)
      setFolderTrashCandidate(null)
    } catch {
      setFolderTrashError(true)
    }
  }

  const handleRestoreTrashEntry = async (entry: TrashEntry) => {
    if (entry.type === 'folder') {
      await restoreFolder(entry.id)
      await refreshApi()
    } else {
      await restoreRequest(entry.id)
    }
  }

  const handleDeleteTrashEntry = async (entry: TrashEntry) => {
    if (entry.type === 'folder') {
      await permanentlyDeleteFolder(entry.id)
      await refreshApi()
    } else {
      await permanentlyDeleteRequest(entry.id)
    }
  }

  const handleEmptyTrash = async () => {
    await emptyFolderTrash('apiRequests')
    await refreshApi()
  }

  const menuRequest = menu ? requests.find((r) => r.id === menu.reqId) : undefined
  const totalMatches = grouped.reduce((sum, g) => sum + g.reqs.length, 0) + unassigned.length

  return (
    <>
      <MasterDetailLayout
        title="Requests"
        widthStorageKey="api-requests"
        subtitle={`${requests.length} saved · ${collections.length} collections`}
        sidebarActions={
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => setTrashOpen(true)}
            aria-label={`Open API Trash, ${trashEntries.length} item${
              trashEntries.length === 1 ? '' : 's'
            }`}
          >
            <TrashIcon size={12} aria-hidden="true" />
            Trash{trashEntries.length > 0 ? ` (${trashEntries.length})` : ''}
          </Button>
        }
        sidebarOpen={open}
        onCrampedChange={onCrampedChange}
        showSidebarWhenCramped={showWhenCramped}
        onCloseCrampedSidebar={onCloseCramped}
        sidebar={
          <>
            <div className="border-b border-[var(--color-border)] p-2">
              <SearchInput
                value={search}
                onValueChange={setSearch}
                placeholder="Search requests"
                aria-label="Search saved requests"
                clearLabel="Clear request search"
              />
              {needle && (
                <p className="mt-1.5 text-2xs text-[var(--color-text-muted)]" aria-live="polite">
                  {totalMatches} matching {totalMatches === 1 ? 'request' : 'requests'}
                </p>
              )}
            </div>

            <ResourceFolderTree
              folders={apiFolders}
              selectedFolderId={selectedFolderId}
              onSelect={setSelectedFolderId}
              onCreate={async (parentId) => {
                const folder = await createFolder({
                  name: 'New folder',
                  kind: 'apiRequests',
                  parentId,
                })
                await refreshApi()
                return folder
              }}
              onUpdate={async (id, patch) => {
                await updateFolder(id, patch)
                await refreshApi()
              }}
              onMove={async (id, parentId, index) => {
                await moveFolder(id, parentId, index)
                await refreshApi()
              }}
              onTrash={(folder) => {
                setFolderTrashError(false)
                setFolderTrashCandidate(folder)
              }}
              itemCounts={folderCounts}
              label="API request folders"
            />

            <div className="min-h-0 flex-1 overflow-x-hidden overflow-y-auto p-2">
              {grouped.map(({ col, reqs, total }) => {
                const isExpanded = !!needle || !collapsedCols.has(col.id)
                const isRenaming = editingColId === col.id
                return (
                  <div key={col.id} className="mb-2">
                    <div className="group flex items-center gap-1 rounded px-1 hover:bg-[var(--color-surface-hover)]">
                      {isRenaming ? (
                        <Input
                          ref={renameInputRef}
                          value={editingColName}
                          onChange={(e) => setEditingColName(e.target.value)}
                          onBlur={() => void commitRename(col)}
                          aria-label={`Rename collection ${col.name}`}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter') void commitRename(col)
                            if (e.key === 'Escape') setEditingColId(null)
                          }}
                          // Boxed rather than inline: the border is what tells you the
                          // row has flipped into edit mode. The accent colour comes from
                          // Input's own `focus:` border — the field is autofocused on entering
                          // rename mode and commits on blur, so it is focused for its whole
                          // life. Restating the accent as a plain class here would do nothing:
                          // it ties with Input's resting border on specificity and loses on
                          // stylesheet order.
                          className="my-1 min-w-0 flex-1 font-bold"
                        />
                      ) : (
                        <>
                          <Button
                            type="button"
                            variant="ghost"
                            size="xs"
                            onClick={() => toggleCol(col.id)}
                            aria-expanded={isExpanded}
                            className="min-w-0 flex-1 justify-start gap-1.5 py-1.5 text-left"
                          >
                            {isExpanded ? (
                              <CaretDownIcon size={12} weight="bold" aria-hidden="true" />
                            ) : (
                              <CaretRightIcon size={12} weight="bold" aria-hidden="true" />
                            )}
                            <span className="min-w-0 flex-1 truncate text-xs font-bold text-[var(--color-text)]">
                              {col.name}
                            </span>
                            <span className="shrink-0 text-2xs text-[var(--color-text-muted)]">
                              {total}
                            </span>
                          </Button>
                          <Button
                            type="button"
                            variant="icon"
                            size="xs"
                            onClick={() => onRunCollection?.(col)}
                            title={`Run all requests in ${col.name}`}
                            aria-label={`Run all requests in ${col.name}`}
                            disabled={collectionRun?.running}
                            className="opacity-0 focus-visible:opacity-100 group-hover:opacity-100"
                          >
                            <PlayIcon size={12} weight="fill" aria-hidden="true" />
                          </Button>
                          {collectionRun?.collectionId === col.id && collectionRun.running && (
                            <Button
                              type="button"
                              variant="icon"
                              size="xs"
                              onClick={onCancelCollection}
                              title="Cancel collection run"
                              aria-label="Cancel collection run"
                              className="text-[var(--color-error)]"
                            >
                              <StopIcon size={12} weight="fill" aria-hidden="true" />
                            </Button>
                          )}
                          <Button
                            type="button"
                            variant="icon"
                            size="xs"
                            onClick={() => startRename(col)}
                            title={`Rename ${col.name}`}
                            aria-label={`Rename collection ${col.name}`}
                            className="opacity-0 focus-visible:opacity-100 group-hover:opacity-100"
                          >
                            <PencilSimpleIcon size={12} aria-hidden="true" />
                          </Button>
                        </>
                      )}
                    </div>

                    {isExpanded && (
                      <div className="ml-3 mt-1 flex flex-col gap-0.5 border-l border-[var(--color-border)] pl-1">
                        {reqs.map((req) => (
                          <RequestRow
                            key={req.id}
                            req={req}
                            rowId={`${requestRowsId}-request-${req.id}`}
                            isActive={req.id === activeRequestId}
                            tabIndex={
                              visibleRequestIds[0] === req.id || req.id === activeRequestId ? 0 : -1
                            }
                            onSelect={() => onSelect(req)}
                            onOpenMenu={openMenu}
                            onKeyDown={handleRowKeyDown}
                          />
                        ))}
                        {collectionRun?.collectionId === col.id && (
                          <div
                            className="px-2 py-1 text-2xs text-[var(--color-text-muted)]"
                            aria-live="polite"
                          >
                            {collectionRun.running
                              ? 'Running collection…'
                              : 'Collection run complete'}
                            {reqs.map((request) => {
                              const result = collectionRun.results[request.id]
                              return result ? (
                                <div key={request.id} className="flex justify-between gap-2">
                                  <span className="truncate">{request.name}</span>
                                  <span
                                    className={
                                      result.status === 'passed'
                                        ? 'text-[var(--color-success)]'
                                        : result.status === 'failed'
                                          ? 'text-[var(--color-error)]'
                                          : ''
                                    }
                                  >
                                    {result.detail}
                                  </span>
                                </div>
                              ) : null
                            })}
                          </div>
                        )}
                        {reqs.length === 0 && (
                          <p className="px-2 py-1 text-2xs italic text-[var(--color-text-muted)]">
                            Empty collection
                          </p>
                        )}
                      </div>
                    )}
                  </div>
                )
              })}

              {unassigned.length > 0 && (
                <div className="mt-3">
                  <SectionLabel as="h3" className="mb-1 px-2">
                    Unassigned
                  </SectionLabel>
                  <div className="flex flex-col gap-0.5">
                    {unassigned.map((req) => (
                      <RequestRow
                        key={req.id}
                        req={req}
                        rowId={`${requestRowsId}-request-${req.id}`}
                        isActive={req.id === activeRequestId}
                        tabIndex={
                          visibleRequestIds[0] === req.id || req.id === activeRequestId ? 0 : -1
                        }
                        onSelect={() => onSelect(req)}
                        onOpenMenu={openMenu}
                        onKeyDown={handleRowKeyDown}
                      />
                    ))}
                  </div>
                </div>
              )}

              {requests.length === 0 && (
                <EmptyState
                  icon={TrayIcon}
                  size="sm"
                  title="No saved requests"
                  description="Send a request, then Save it to build up a collection."
                />
              )}

              {requests.length > 0 && totalMatches === 0 && (
                <EmptyState
                  icon={MagnifyingGlassIcon}
                  size="sm"
                  title="No matches"
                  description="Try a different search term."
                  action={
                    <Button
                      type="button"
                      variant="secondary"
                      size="sm"
                      onClick={() => setSearch('')}
                    >
                      Clear search
                    </Button>
                  }
                />
              )}

              {requestHistory.length > 0 && (
                <div className="mt-4 border-t border-[var(--color-border)] pt-2">
                  <Button
                    type="button"
                    variant="ghost"
                    size="xs"
                    aria-expanded={expandedHistory}
                    className="w-full justify-start gap-1.5 px-2 text-2xs font-bold uppercase tracking-wider"
                    onClick={() => setExpandedHistory((v) => !v)}
                  >
                    {expandedHistory ? (
                      <CaretDownIcon size={12} weight="bold" aria-hidden="true" />
                    ) : (
                      <CaretRightIcon size={12} weight="bold" aria-hidden="true" />
                    )}
                    <ClockCounterClockwiseIcon size={12} aria-hidden="true" />
                    <span>History</span>
                    <span className="ml-auto normal-case">{requestHistory.length}</span>
                  </Button>
                  {expandedHistory && (
                    <div className="mt-1 flex flex-col gap-0.5">
                      {requestHistory.map((entry) => {
                        const [method, ...urlParts] = entry.input.split(' ')
                        const histUrl = urlParts.join(' ')
                        return (
                          <Button
                            type="button"
                            variant="ghost"
                            size="xs"
                            key={entry.id}
                            className="w-full justify-start gap-1.5 text-left hover:bg-[var(--color-surface-hover)]"
                            title={`${entry.input}\n${entry.output}\nClick to restore`}
                            aria-label={`Restore ${entry.input}`}
                            onClick={() => onLoadFromHistory?.(entry)}
                          >
                            <span
                              className={`shrink-0 text-2xs font-bold ${httpMethodTextClass(method ?? 'GET')}`}
                            >
                              {method}
                            </span>
                            <span className="min-w-0 flex-1 truncate text-[var(--color-text)]">
                              {histUrl}
                            </span>
                            <span className="shrink-0 text-[var(--color-text-muted)]">
                              {entry.output.split('·')[1]?.trim() ?? ''}
                            </span>
                          </Button>
                        )
                      })}
                    </div>
                  )}
                </div>
              )}
            </div>

            <div className="flex items-center justify-between gap-2 border-t border-[var(--color-border)] px-2 py-1.5">
              <span className="text-2xs text-[var(--color-text-muted)]">Library</span>
              <div className="flex items-center gap-1">
                <Button
                  type="button"
                  variant="icon"
                  size="xs"
                  onClick={onImport}
                  title="Import API data from Postman, OpenAPI, AsyncAPI, protobuf, GraphQL, or JSON"
                  aria-label="Import API data"
                >
                  <UploadSimpleIcon size={14} aria-hidden="true" />
                </Button>
                <Button
                  type="button"
                  variant="icon"
                  size="xs"
                  onClick={onExport}
                  title="Copy the API library to the clipboard as JSON"
                  aria-label="Export API library"
                >
                  <DownloadSimpleIcon size={14} aria-hidden="true" />
                </Button>
              </div>
            </div>
          </>
        }
      >
        {children}
      </MasterDetailLayout>

      {/* Overlays sit outside the layout: the sidebar collapses to `w-0 overflow-hidden`, which
          would clip a `position: fixed` menu rendered inside it. */}
      {menu && menuRequest && (
        <div
          ref={menuRef}
          role="menu"
          aria-label={`Actions for ${menuRequest.name}`}
          onKeyDown={handleMenuKeyDown}
          style={{
            position: 'fixed',
            top: menu.y,
            left: menu.x,
            width: MENU_WIDTH,
            maxHeight: MENU_MAX_HEIGHT,
            zIndex: 'var(--z-popover)',
          }}
          className="overflow-y-auto rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-surface-raised)] py-1 shadow-lg"
        >
          {menu.view === 'root' ? (
            <>
              <MenuItem onClick={() => setMenu({ ...menu, view: 'move' })}>
                Move to collection…
              </MenuItem>
              <MenuItem onClick={() => void handleDuplicate(menu.reqId)}>Duplicate</MenuItem>
              <div className="my-1 border-t border-[var(--color-border)]" />
              <MenuItem
                tone="danger"
                onClick={() => {
                  // closeMenu (not setMenu(null)) so focus returns to the row's
                  // trigger — that is what the confirm dialog restores to on cancel.
                  closeMenu()
                  setRequestTrashError(false)
                  setPendingRequestDelete(menuRequest)
                }}
              >
                Move to Trash…
              </MenuItem>
            </>
          ) : (
            <>
              <MenuItem onClick={() => void handleAssignCollection(menu.reqId, null)}>
                (Unassigned)
              </MenuItem>
              {collections.map((col) => (
                <MenuItem
                  key={col.id}
                  onClick={() => void handleAssignCollection(menu.reqId, col.id)}
                >
                  {col.name}
                </MenuItem>
              ))}
              {collections.length === 0 && (
                <p className="px-3 py-2 text-2xs text-[var(--color-text-muted)]">
                  No collections yet.
                </p>
              )}
            </>
          )}
        </div>
      )}

      {pendingRequestDelete && (
        <ConfirmDialog
          title="Move request to Trash"
          confirmLabel="Move to Trash"
          onClose={() => setPendingRequestDelete(null)}
          onConfirm={() => {
            const id = pendingRequestDelete.id
            setRequestTrashError(false)
            void deleteRequest(id)
              .then(() => setPendingRequestDelete(null))
              .catch(() => setRequestTrashError(true))
          }}
        >
          <p>
            Move <strong>{pendingRequestDelete.name}</strong> to Trash? You can restore it later.
          </p>
          {requestTrashError && (
            <p role="alert" className="mt-2 text-[var(--color-error)]">
              Could not move this request to Trash. Try again.
            </p>
          )}
        </ConfirmDialog>
      )}
      {folderTrashCandidate && (
        <ConfirmDialog
          title="Move collection to Trash"
          confirmLabel="Move collection to Trash"
          onClose={() => setFolderTrashCandidate(null)}
          onConfirm={() => void handleTrashFolder()}
        >
          <p>
            Move <strong>{folderTrashCandidate.name}</strong>, its nested collections, and requests
            to Trash?
          </p>
          {folderTrashError && (
            <p role="alert" className="mt-2 text-[var(--color-error)]">
              Could not move this collection to Trash. Try again.
            </p>
          )}
        </ConfirmDialog>
      )}
      {trashOpen && (
        <TrashDialog
          title="API Trash"
          entries={trashEntries}
          onClose={() => setTrashOpen(false)}
          onRestore={handleRestoreTrashEntry}
          onDeletePermanently={handleDeleteTrashEntry}
          onEmpty={handleEmptyTrash}
        />
      )}
    </>
  )
}

type MenuItemProps = {
  children: React.ReactNode
  onClick: () => void
  tone?: 'danger' | 'default'
}

function MenuItem({ children, onClick, tone = 'default' }: MenuItemProps) {
  return (
    <Button
      type="button"
      role="menuitem"
      variant="ghost"
      size="sm"
      onClick={onClick}
      className={`w-full justify-start rounded-none px-3 text-left ${
        tone === 'danger' ? 'text-[var(--color-error)]' : 'text-[var(--color-text)]'
      }`}
    >
      <span className="min-w-0 truncate">{children}</span>
    </Button>
  )
}

type RequestRowProps = {
  req: ApiRequest
  rowId: string
  isActive: boolean
  tabIndex: number
  onSelect: () => void
  onOpenMenu: (trigger: HTMLElement, reqId: string, x: number, y: number) => void
  onKeyDown: (e: KeyboardEvent<HTMLElement>, reqId: string) => void
}

function RequestRow({
  req,
  rowId,
  isActive,
  tabIndex,
  onSelect,
  onOpenMenu,
  onKeyDown,
}: RequestRowProps) {
  const menuButtonRef = useRef<HTMLButtonElement>(null)

  return (
    <div
      className={`group flex items-center rounded text-xs ${
        isActive
          ? 'bg-[var(--color-accent-dim)] text-[var(--color-accent)]'
          : 'text-[var(--color-text)] hover:bg-[var(--color-surface-hover)]'
      }`}
      onContextMenu={(e) => {
        e.preventDefault()
        onOpenMenu(menuButtonRef.current ?? e.currentTarget, req.id, e.clientX, e.clientY)
      }}
    >
      <Button
        id={rowId}
        type="button"
        variant="ghost"
        size="sm"
        tabIndex={tabIndex}
        className="min-w-0 flex-1 justify-between gap-2 text-left hover:bg-transparent"
        onClick={onSelect}
        onKeyDown={(e) => onKeyDown(e, req.id)}
        aria-label={req.name}
        aria-current={isActive ? 'true' : undefined}
        title={`${req.method} ${req.url}`}
      >
        <span className="min-w-0 flex-1 truncate">{req.name}</span>
        <span className={`shrink-0 text-2xs font-bold ${httpMethodTextClass(req.method)}`}>
          {req.method}
        </span>
      </Button>
      <Button
        ref={menuButtonRef}
        type="button"
        variant="icon"
        size="xs"
        tabIndex={tabIndex}
        onClick={(e) => {
          const rect = e.currentTarget.getBoundingClientRect()
          onOpenMenu(e.currentTarget, req.id, rect.left, rect.bottom + 2)
        }}
        onKeyDown={(e) => onKeyDown(e, req.id)}
        className="shrink-0 opacity-0 focus-visible:opacity-100 group-hover:opacity-100"
        title={`Actions for ${req.name}`}
        aria-label={`Actions for ${req.name}`}
        aria-haspopup="menu"
      >
        <DotsThreeVerticalIcon size={14} weight="bold" aria-hidden="true" />
      </Button>
    </div>
  )
}
