import { call } from './bridge';
import type { FavoriteCollection, FavoriteEdit, FavoriteReference, ModCollection } from '../types';
import type { ConflictReviewSummary } from '../types';
import type { LaunchConfiguration, LaunchMode, ModCreator, ModTask, ModSound, TrashEntry, WorkshopItem, WorkshopGroup, WorkshopQuery, WorkshopPage, ModRenamePreview, NativeLibrariesState, NativeLibraryPlan, NativeLibraryDownloadPlan, DllScreening, L4nPluginsState, L4nPluginPlan, PluginOverlayFields, IntakeResult, IntakeDetails, IntakeImportPlan } from '../types';
import type { Category, Conflict, DxvkRuntime, GameInfo, Mod, ModMeta, PlatformPlugin, PlatformRuntime, Profile, Server, ServerLayout, SteamProfile } from '../types';

export interface BrowserArchive { items: { name: string; size: number }[] }
export interface ConflictFilePage { total: number; pageSize: number; files: { path: string; modIds: string[] }[] }
interface VpkPreview { file: string; name: string; title: string; sizeMB: number; fileCount: number; files: { name: string; size: number }[]; warning: string }
export type LocalModInput = { targetExists: boolean } & (({ kind: 'vpk' } & VpkPreview)
  | { kind: 'folder'; file: string; name: string; prefix: string; sourceStamp: string });
/** maxConcurrent：1–4，默认 2；speedLimit：B/s，0 = 不限。工坊和 GameMaps 合计共享这个额度 */
export interface DownloadSettings { maxConcurrent: number; speedLimit: number }
export interface WorkshopPreviewResult { dataUrl: string | null; detailOnly?: boolean }
export interface Snapshot {
  game: GameInfo;
  launch: LaunchConfiguration;
  installations: { root: string; build: string }[];
  runtime: PlatformRuntime;
  dxvk: DxvkRuntime & { configured: boolean };
  plugins: PlatformPlugin[];
  availablePlugins?: PlatformPlugin[];
  nativeLibraries?: NativeLibrariesState;
  /** L4N 子插件 */
  l4nPlugins?: L4nPluginsState;
  mods: Mod[]; categories: Category[]; profiles: Profile[]; activeProfileId: string;
  modCollections?: ModCollection[];
  conflicts: Conflict[]; servers: Server[];
  conflictReviews?: Record<string, ConflictReviewSummary>;
  modState: { writable: boolean; addonListPath: string; missingByProfile?: Record<string, string[]> };
  capabilities: { plugins: boolean; mods: boolean; servers: boolean; config: boolean };
  /** 外部平台包（Skeeto 等） */
  issues: { code: string; message: string }[];
  checkedAt: string;
  /** 后端持久化标记 */
  modMeta?: Record<string, ModMeta>;
  favoriteCollections?: FavoriteCollection[];
  favoriteRefs?: Record<string, FavoriteReference>;
  tasks?: ModTask[];
  /** Matcha 回收站，按删除时间倒序 */
  trash?: TrashEntry[];
  /** 后端持久化的服务器合集 */
  serverLayout?: ServerLayout;
}
export const api = {
  saveModCollection: (collection: Pick<ModCollection, 'name' | 'modIds'> & { id?: string }, gameRoot: string) => call<{ id: string }>('save-mod-collection', { collection, gameRoot }, true),
  dissolveModCollection: (id: string, gameRoot: string) => call('dissolve-mod-collection', { id, gameRoot }, true),
  previewModRename: (ids: string[], gameRoot: string, automatic = true, name = '') => call<ModRenamePreview>('mod-rename-preview', { ids, gameRoot, automatic, name }),
  applyModRename: (plan: ModRenamePreview) => call<{ count: number; changes: { id: string; newId: string }[] }>('mod-rename-apply', { ids: plan.changes.map(c => c.id), gameRoot: plan.gameRoot, automatic: plan.automatic, name: plan.name, signature: plan.signature }, true),
  dllSourceFetch: (url: string, type: 'github' | 'workshop') => call<{ sourceId: string; title: string; assets: { id: string; name: string; size: number | null }[] }>('dll-source-fetch', { url, type }),
  dllSourcePreview: (sourceId: string, assetId: string) => call<{planId:string; target:string; asset:{name:string;size:number|null}}>('dll-source-download-preview', {sourceId, assetId}),
  dllSourceDownload: (planId: string) => call<{ file: string; intake?: IntakeResult }>('dll-source-download', {planId}, true),

  loadSnapshot: () => call<Snapshot>('snapshot'),
  gameStatus: () => call<{ root: string; running: boolean; pid: number | null; startedAt: string | null }>('game-status'),
  /** 主页玩家卡片：本机最近登录的 Steam 账号；找不到账号时 profile 为 null（见 docs/platform/SERVERS.md） */
  steamProfile: () => call<{ profile: SteamProfile | null }>('steam-profile'),
  libraryPreview: (id: string, enabled: boolean) => call<NativeLibraryPlan>('library-preview', { id, enabled }),
  libraryApply: (planId: string) => call('library-apply', { planId }, true),
  libraryRecover: (id: string) => call('library-recover', { id }, true),
  // L4N / DXVK 按需下载、DLL 模组更新、危险筛查：见 docs/platform/RELEASE_VERIFICATION.md
  libraryDownloadPreview: (id: 'l4n' | 'dxvk') => call<NativeLibraryDownloadPlan>('library-download-preview', { id }),
  /** 下载进度走 task_progress（kind platform-download，sourceId native:<id>），完成后发 objects_changed */
  libraryDownload: (planId: string) => call<{ taskId: string }>('library-download', { planId }, true),
  /** 立刻按清单声明的更新来源查一遍（平时后台每天查一次），只查不下载 */
  dllUpdatesCheck: () => call<{ checkedAt: string; updates: number }>('dll-updates-check', {}),
  /** 下载某个模组的新版本到暂存区，核对签名并做危险筛查；进度走 task_progress（sourceId plugin:<id>） */
  pluginUpdateFetch: (id: string) => call<IntakeResult>('plugin-update-fetch', { id }, true),
  /** 重新做一次危险筛查：已装的模组给 pluginId，暂存的包给 intakeId */
  dllScreen: (target: { pluginId: string } | { intakeId: string }) => call<DllScreening>('dll-screen', target),
  // L4N 子插件：整个 DLL 在 bin/neko/plugins 和停用目录之间移动，先预览再确认
  l4nPluginPreview: (req: { operation: 'import'; file: string } | { operation: 'set-enabled'; pluginId: string; enabled: boolean } | {operation:'update'|'rollback'|'uninstall';pluginId:string;file?:string}) => call<L4nPluginPlan>('l4n-plugin-preview', req),
  l4nPluginApply: (planId: string) => call<{ pluginId: string; enabled: boolean }>('l4n-plugin-apply', { planId }, true),
  l4nPluginRecover: () => call('l4n-plugin-recover', {}, true),
  pluginCover: (id: string, kind: 'module' | 'collection' | 'catalog', collectionId?: string) => call<{ dataUrl: string | null }>('plugin-cover', { id, kind, ...(collectionId ? { collectionId } : {}) }),
  /** 详情页内容块引用的包内图片；路径须在 presentation 里声明过（见 docs/platform/DLL_SPEC.md） */
  pluginAsset: (id: string, path: string) => call<{ dataUrl: string | null }>('plugin-asset', { id, path }),
  /** 保存「编辑资料」：写入 Matcha 自己的补充资料，不改作者的包（见 docs/platform/DLL_SPEC.md） */
  pluginOverlaySave: (id: string, fields: PluginOverlayFields) => call<{ ok: true }>('plugin-overlay-save', { id, fields }),
  selectGame: (gameRoot: string) => call<Snapshot>('select-game', { gameRoot }),
  saveProfile: (profile: Profile) => call('save-profile', { profile }),
  selectProfile: (id: string) => call('select-profile', { id }),
  deleteProfile: (id: string) => call('delete-profile', { id }),
  removeMissingProfileMods: (id: string, gameRoot: string, modIds: string[]) =>
    call<{ removed: string[] }>('remove-missing-profile-mods', { id, gameRoot, modIds }, true),
  saveCategories: (categories: Category[], assignments: Record<string, string>) => call('save-categories', { categories, assignments }),
  renameMod: (gameRoot: string, mod: Pick<Mod, 'id' | 'title' | 'sourceTitle'>, name: string | null) =>
    call<{ changeCount: number }>('rename-mod', {
      gameRoot, id: mod.id, name, expected: { title: mod.title, sourceTitle: mod.sourceTitle ?? mod.title },
    }, true),
  previewMod: (file: string) => call<VpkPreview>('preview-mod', { file }),
  copyModFiles: (ids: string[], gameRoot: string, favorites = false) => call<{ paths: string[] }>('copy-mod-files', { ids, gameRoot, favorites }),
  queueVpkDrop: (paths: string[]) => call<{ queued: number; errors: string[] }>('vpk-drop', { paths }, true),
  previewModInput: (file: string) => call<LocalModInput | { kind: 'shard' } | { kind: 'unsupported' }>('preview-mod-input', { file, replaceExisting: true }),
  importMod: (input: Extract<LocalModInput, { kind: 'vpk' }>, gameRoot: string, favoriteId?:string) => call<{ id: string; enabled: boolean; replaced?: boolean }>('import-mod', { file: input.file, replaceExisting: input.targetExists, gameRoot, favoriteId }, true),
  packModFolder: (input: Extract<LocalModInput, { kind: 'folder' }>, gameRoot: string, categoryId: string, favoriteId?:string) =>
    call<{ taskId: string }>('pack-mod-folder', { file: input.file, replaceExisting: input.targetExists, sourceStamp: input.sourceStamp, gameRoot, categoryId, favoriteId }, true),
  browserArchive: (id: string) => call<BrowserArchive>('browser-archive', { id }),
  /** creators：前端从来源链找到的作者页，后端存进 Mod 的 origin.creators（docs/platform/MODS.md） */
  browserImport: (id: string, selected?: string[], creators?: ModCreator[]) => call<{ imported: string[]; errors: string[] }>('browser-import', { id, selected, ...(creators?.length ? { creators } : {}) }, true),
  /** 返回 JPEG data URL，无图为 null */
  modThumbnail: (id: string) => call<{ dataUrl: string | null }>('mod-thumbnail', { id }),
  conflictFiles: (gameRoot: string, modIds: string[], query: string, page: number) =>
    call<ConflictFilePage>('mod-conflict-files', { gameRoot, modIds, query, page }),
  trashThumbnail: (trashId: string) => call<{ dataUrl: string | null; dirs?: string[] }>('trash-thumbnail', { trashId }),
  /** 按 id 替换记录；值为 null 表示删除该 id 的记录 */
  saveModMeta: (patch: Record<string, ModMeta | null>,scope?:'inbox') => call('save-mod-meta', { patch,scope }),
  previewFavoriteCollection:(edit:FavoriteEdit)=>call<{duplicates:{name:string;file:string;previous:string;incoming:string}[];expected:unknown}>('preview-favorite-collection',edit),
  editFavoriteCollection: (edit: FavoriteEdit,expected?:unknown) => call<{id: string; favoriteCollections: FavoriteCollection[]}>('edit-favorite-collection', {...edit,expected},true),
  packFavoriteFolder:(id:string)=>call<{taskId:string}>('pack-favorite-folder',{id},true),
  previewRecycleFavorites:(ids:string[])=>call<{file:string;stamp:string;folder:boolean}[]>('preview-recycle-favorites',{ids}),
  recycleFavoriteFiles:(ids:string[],plan:{file:string;stamp:string;folder:boolean}[])=>call('recycle-favorite-files',{ids,plan},true),
  previewBookmarks:(paths:string[],collectionId?:string)=>call<{duplicates:{name:string;file:string;previous:string;incoming:string}[];expected:unknown}>('preview-bookmark-files',{paths,collectionId}),
  bookmarkFiles:(paths:string[],collectionId?:string,expected?:unknown)=>call<{ids:string[];count:number;skipped:string[]}>('bookmark-files',{paths,collectionId,expected},true),
  removeFavorites:(ids:string[])=>call<{count:number}>('remove-favorites',{ids}),
  trashFavorites:(ids:string[])=>call<{count:number;trashed:TrashEntry[]}>('trash-favorites',{ids}),
  importFavorite:(id:string,gameRoot:string)=>call<{id:string}>('import-favorite',{id,gameRoot},true),
  favoriteToProfiles: (favoriteIds:string[],profileIds:string[],gameRoot:string) => call<{added:number;lines:string[]}>('favorite-to-profiles',{favoriteIds,profileIds,gameRoot},true),
  /** 只读：删除确认框用。预览里的 trashId 不是最终值 */
  previewDeleteMods: (ids: string[]) => call<{ mods: TrashEntry[]; sizeBytes: number }>('preview-delete-mods', { ids }),
  deleteMods: (ids: string[]) => call<{ trashed: { trashId: string; modId: string; files: string[] }[] }>('delete-mods', { ids }, true),
  restoreMods: (trashIds: string[]) => call<{ restored: string[]; conflicts: { trashId: string; reason: string }[] }>('restore-mods', { trashIds }, true),
  /** 永久删除，不可恢复 */
  purgeTrash: (trashIds: string[] | 'all') => call<{ purged: string[] }>('purge-trash', { trashIds }, true),
  extractMod: (id: string, target?: string) => call<{ taskId: string }>('extract-mod', { id, target }, true),
  revealPath: (path: string) =>call<{ status: 'opened' }>('reveal-path', { path }),
  modSounds: (id: string) => call<ModSound[]>('mod-sounds', { id }),
  modSound: (id: string, path: string) => call<{ mime: string; base64: string; durationMs?: number }>('mod-sound', { id, path }),
  workshopResolve: (ids: string[]) => call<{ items: WorkshopItem[]; groups: WorkshopGroup[] }>('workshop-resolve', { ids }),
  workshopBrowse: (query: WorkshopQuery) => call<WorkshopPage>('workshop-browse', { ...query }),
  workshopDetail: (id: string) => call<WorkshopItem>('workshop-detail', { id }),
  workshopPreview: (id: string, size?: 'card' | 'detail', requestId?: string) =>
    call<WorkshopPreviewResult>('workshop-preview', { id, size, requestId }),
  cancelWorkshopPreview: (requestId: string) => call('workshop-preview-cancel', { requestId }),
  workshopOpen: (id?: string) => call('workshop-open', { id }),
  workshopDownload: (ids: string[], groups?: WorkshopGroup[]) => call<{ taskIds: string[] }>('workshop-download', { ids, groups }, true),
  taskList: () => call<ModTask[]>('task-list'),
  taskCancel: (taskId: string) => call<ModTask>('task-cancel', { taskId }),
  taskRetry: (taskId: string) => call<ModTask>('task-retry', { taskId }, true),
  // ---------- 下载页（docs/platform/MODS.md）：暂停保留进度、继续回到队尾从头传；删除只动记录，文件和 Mod 都留着 ----------
  taskPause: (taskId: string) => call<ModTask>('task-pause', { taskId }),
  taskResume: (taskId: string) => call<ModTask>('task-resume', { taskId }),
  /** 只删 done / failed / canceled；按回执里的 removed 移除行 */
  taskRemove: (taskIds: string[]) => call<{ removed: string[] }>('task-remove', { taskIds }),
  downloadSettingsGet: () => call<DownloadSettings>('download-settings-get'),
  /** 可以只传一个字段；返回保存后的完整设置 */
  downloadSettingsSet: (patch: Partial<DownloadSettings>) => call<DownloadSettings>('download-settings-set', { ...patch }),
  applyModProfile: (id: string) => call<{ status: string; enabledCount: number; backup: string | null }>('apply-mod-profile', { id }, true),
  planInstall: () => call<{ id: string; gameRoot: string; changes: string[] }>('plan-install'),
  applyInstall: (planId: string) => call('apply-install', { planId }, true),
  restore: () => call('restore', {}, true),
  resumeRuntime: () => call('resume-runtime', {}, true),
  recover: () => call('recover', {}, true),
  /** 目录或 ZIP；不是标准 SDK 包时抛 plugin_package_incomplete / plugin_package_rejected，details 为 IntakeResult */
  validatePlugin: (pluginDirectory: string) => call<{ manifest: PlatformPlugin; preparedDirectory?: string; intakeId?: string; candidateId?: string }>('validate-plugin', { pluginDirectory }),
  // ---------- 本地包检查与导入（docs/platform/DLL_SPEC.md）：只在 Matcha 数据目录暂存，作者文件和游戏目录不动 ----------
  pluginIntakeInspect: (file: string) => call<IntakeResult>('plugin-intake-inspect', { file }),
  pluginIntakeDetails: (intakeId: string) => call<IntakeDetails>('plugin-intake-details', { intakeId }),
  pluginIntakeImportPreview: (intakeId: string, candidateId: string) => call<IntakeImportPlan>('plugin-intake-import-preview', { intakeId, candidateId }),
  pluginIntakeImport: (planId: string) => call<{ id?: string; host: 'flare' | 'l4n'; operation: 'install' | 'update'; enabled: boolean; metadataWarning?: { message: string } }>('plugin-intake-import', { planId }, true),
  installPlugin: (pluginDirectory: string) => call('install-plugin', { pluginDirectory }, true),
  updatePlugin: (pluginDirectory: string) => call('update-plugin', { pluginDirectory }, true),
  previewPluginMaintenance: (pluginId:string, operation:'uninstall'|'rollback') => call<{
    planId:string; gameRoot:string; name:string; version:string; targetVersion?:string; directory:string; files:{path:string;bytes:number}[]; backupDirectory?:string;
  }>('plugin-maintenance-preview',{pluginId,operation}),
  applyPluginMaintenance: (planId:string) => call<{backupDirectory:string;metadataWarning?:{message:string}}>('plugin-maintenance-apply',{planId},true),
  setPluginEnabled: (pluginId: string, enabled: boolean) => call('set-plugin-enabled', { pluginId, enabled }, true),
  invoke: (pid: number, pluginId: string, actionId: string, args: Record<string, unknown>, approved: boolean) => call('invoke', { pid, pluginId, actionId, args }, approved),
  /** 有受管外部平台时必须带 platformPlanId，返回 { taskId }；否则照旧返回 { status } */
  launch: (profileId: string, mode: LaunchMode) =>
    call<{ status: 'requested'; pid?: number } | { taskId: string }>('launch', { profileId, mode }, true),
  stopGame: (gameRoot: string, pid: number, startedAt: string) => call<{ status: 'stopped' | 'exited' }>('stop-game', { gameRoot, pid, startedAt }, true),
  setLaunchMode: (mode: LaunchMode) => call<LaunchConfiguration>('set-launch-mode', { mode }),
  queryServers: (ids: string[]) => call<Server[]>('query-servers', { ids }),
};
