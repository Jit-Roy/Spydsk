export type AppMode = 'explorer' | 'quick_clean' | 'browser_cache' | 'dev_clean' | 'duplicates' | 'deep_clean' | 'space_saver' | 'settings';
export type CategoryFilterType = 'All' | 'Images' | 'Videos' | 'Zip' | 'Documents' | 'Others';

export interface AppSettings {
  showHiddenSystemFiles: boolean;
  skipJunctions: boolean;
  scanUnitFormat: 'adaptive' | 'iec';
  protectedPaths: string[];
  minFileSizeValue: number;
  minFileSizeUnit: 'KB' | 'MB' | 'GB';
  minFileSizeKb: number;
}

export const DEFAULT_SETTINGS: AppSettings = {
  showHiddenSystemFiles: false,
  skipJunctions: true,
  scanUnitFormat: 'adaptive',
  protectedPaths: [
    'C:\\Windows',
    'C:\\Program Files',
    'C:\\Program Files (x86)',
  ],
  minFileSizeValue: 0,
  minFileSizeUnit: 'KB',
  minFileSizeKb: 0,
};

export interface DriveInfo {
  mount_point: string;
  volume_name: string;
  fs_type: string;
  total_bytes: number;
  free_bytes: number;
  used_bytes: number;
  percent_used: number;
}

export interface FileNodeDto {
  id: number;
  parent_id: number | null;
  name: string;
  path: string;
  size: number;
  is_dir: boolean;
  file_count: number;
  dir_count: number;
  has_children: boolean;
  extension: string | null;
  percentage_of_parent: number;
  modified: number;
}

export interface ExtensionStat {
  extension: string;
  category: string;
  color: string;
  total_size: number;
  file_count: number;
  percentage: number;
}

export interface TreemapRect {
  id: number;
  name: string;
  path: string;
  size: number;
  formatted_size: string;
  is_dir: boolean;
  extension: string | null;
  color: string;
  x: number;
  y: number;
  w: number;
  h: number;
  depth: number;
}

export interface ScanProgress {
  files_scanned: number;
  dirs_scanned: number;
  bytes_scanned: number;
  current_path: string;
  elapsed_ms: number;
  is_complete: boolean;
}

export interface ScanSummary {
  root_id: number;
  total_files: number;
  total_dirs: number;
  total_bytes: number;
  elapsed_ms: number;
  root_path: string;
}

export interface CleanCategoryItem {
  id: string;
  name: string;
  description: string;
  path: string;
  paths?: string[];
  size_bytes: number;
  file_count: number;
  is_selected: boolean;
  is_safe: boolean;
}

export interface CategoryChildItem {
  name: string;
  path: string;
  is_dir: boolean;
  size_bytes: number;
  file_count: number;
}

export interface QuickCleanResult {
  total_size_bytes: number;
  total_files: number;
  categories: CleanCategoryItem[];
  elapsed_ms: number;
}

export interface DevCleanItem {
  id: string;
  project_name: string;
  artifact_type: string;
  path: string;
  size_bytes: number;
  file_count: number;
  is_selected: boolean;
}

export interface DevCleanResult {
  total_size_bytes: number;
  total_artifacts: number;
  items: DevCleanItem[];
  elapsed_ms: number;
}

export interface DuplicateFileItem {
  path: string;
  size_bytes: number;
  is_selected: boolean;
}

export interface DuplicateGroup {
  id: string;
  file_name: string;
  size_bytes: number;
  wasted_bytes: number;
  files: DuplicateFileItem[];
}

export interface DuplicateFinderResult {
  total_wasted_bytes: number;
  total_duplicate_files: number;
  groups: DuplicateGroup[];
  elapsed_ms: number;
}

export interface SpaceSaverItem {
  id: string;
  name: string;
  path: string;
  is_dir: boolean;
  original_size_bytes: number;
  estimated_compressed_bytes: number;
  estimated_savings_bytes: number;
  compression_ratio_pct: number;
  category: string;
  file_count: number;
  is_selected: boolean;
}

export interface SpaceSaverResult {
  total_original_bytes: number;
  total_estimated_compressed_bytes: number;
  total_estimated_savings_bytes: number;
  total_items: number;
  items: SpaceSaverItem[];
  elapsed_ms: number;
}

export interface SpaceSaverCompressOptions {
  paths: string[];
  mode: 'zip' | 'compact';
  remove_original: boolean;
  protected_paths?: string[];
}

export interface SpaceSaverCompressResult {
  success: boolean;
  processed_count: number;
  original_bytes: number;
  final_bytes: number;
  freed_bytes: number;
  message: string;
}

export type BrowserCacheTier = 'safe' | 'caution' | 'site_data';

export interface BrowserCacheTarget {
  id: string;
  browser_id: string;
  profile_dir: string;
  profile_name: string;
  category_key: string;
  name: string;
  description: string;
  path: string;
  paths: string[];
  tier: BrowserCacheTier;
  size_bytes: number;
  eligible_size_bytes: number;
  file_count: number;
  eligible_file_count: number;
  is_selected: boolean;
  can_delete: boolean;
  can_compress: boolean;
  is_stale_crx_only: boolean;
}

export interface BrowserProfileSummary {
  browser_id: string;
  profile_dir: string;
  display_name: string;
  account_hint: string;
  last_active_unix: number;
  is_orphaned: boolean;
  is_stale: boolean;
  total_bytes: number;
  safe_cache_bytes: number;
  caution_bytes: number;
  site_data_bytes: number;
}

export interface BrowserOriginHog {
  id: string;
  browser_id: string;
  profile_dir: string;
  profile_name: string;
  origin: string;
  storage_type: string;
  path: string;
  size_bytes: number;
  file_count: number;
  is_safe_cache: boolean;
}

export interface BrowserInstanceInfo {
  browser_id: string;
  browser_name: string;
  user_data_path: string;
  total_bytes: number;
  safe_cache_bytes: number;
  caution_bytes: number;
  site_data_bytes: number;
  total_files: number;
  running_process_count: number;
  profiles: BrowserProfileSummary[];
}

export interface BrowserCacheScanResult {
  browsers: BrowserInstanceInfo[];
  targets: BrowserCacheTarget[];
  origin_hogs: BrowserOriginHog[];
  total_user_data_bytes: number;
  total_safe_cache_bytes: number;
  total_eligible_safe_bytes: number;
  total_caution_bytes: number;
  total_site_data_bytes: number;
  retention_days: number;
  elapsed_ms: number;
}

export interface BrowserCachePurgeResult {
  freed_bytes: number;
  removed_files: number;
  skipped_locked_files: number;
  skipped_locked_bytes: number;
  running_process_count: number;
  message: string;
}

export interface BrowserProcessActionResult {
  closed: boolean;
  remaining_processes: number;
  message: string;
}
