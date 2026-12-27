import React, { useEffect, useState } from 'react';
import { ChevronDown, ChevronRight, File, Folder, Loader2 } from 'lucide-react';
import { CategoryChildItem } from '../types';
import { handleKeyboardActivate } from '../utils';
import { formatBytes } from '../utils';

export interface FolderCardProps {
  itemKey: string;
  title: string;
  description?: string;
  path?: string;
  badges?: React.ReactNode;
  icon?: React.ReactNode;
  sizeText: string;
  subText: string;
  isSelected?: boolean;
  isEmpty?: boolean;
  className?: string;
  tooltip?: string;
  canExpand?: boolean;
  reserveChevronSpace?: boolean;
  isExpanded?: boolean;
  isLoadingChildren?: boolean;
  loadingChildrenText?: string;
  emptyChildrenText?: string;
  rightActions?: React.ReactNode;
  onSelect: () => void;
  onToggleExpand?: () => void;
  childrenItems?: CategoryChildItem[];
  isChildSelected?: (child: CategoryChildItem) => boolean;
  onToggleChild?: (child: CategoryChildItem) => void;
  onToggleChildBatch?: (children: CategoryChildItem[], select: boolean) => void;
  onDoubleClickChild?: (child: CategoryChildItem) => void;
  scanUnitFormat?: 'adaptive' | 'iec';
}

/**
 * Unified Fluent Dark card with single-click selection, arrow-click folder expansion,
 * and granular child row rendering.
 */
export const FolderCard: React.FC<FolderCardProps> = ({
  itemKey,
  title,
  description,
  path,
  badges,
  icon,
  sizeText,
  subText,
  isSelected = false,
  isEmpty = false,
  className = '',
  tooltip,
  canExpand = false,
  reserveChevronSpace,
  isExpanded = false,
  isLoadingChildren = false,
  loadingChildrenText = 'Scanning folder items...',
  emptyChildrenText = 'Folder is clean or empty',
  rightActions,
  onSelect,
  onToggleExpand,
  childrenItems = [],
  isChildSelected,
  onToggleChild,
  onToggleChildBatch,
  onDoubleClickChild,
  scanUnitFormat,
}) => {
  const showChevronSpacer = reserveChevronSpace ?? !!onToggleExpand;
  const [filesStackExpanded, setFilesStackExpanded] = useState(false);

  useEffect(() => {
    setFilesStackExpanded(false);
  }, [itemKey]);

  const handleChevronClick = (e: React.MouseEvent) => {
    e.stopPropagation();
    onToggleExpand?.();
  };

  const childFolders = childrenItems.filter((c) => c.is_dir);
  const childFiles = childrenItems.filter((c) => !c.is_dir);
  const showFileStackGroup = childFolders.length > 0 && childFiles.length > 0;
  const totalFilesBytes = childFiles.reduce((sum, f) => sum + f.size_bytes, 0);
  const allFilesSelected =
    childFiles.length > 0 &&
    (isChildSelected ? childFiles.every((f) => isChildSelected(f)) : false);
  const anyFileSelected =
    childFiles.length > 0 &&
    (isChildSelected ? childFiles.some((f) => isChildSelected(f)) : false);

  const handleToggleFilesStackSelection = () => {
    if (onToggleChildBatch) {
      onToggleChildBatch(childFiles, !allFilesSelected);
    } else if (onToggleChild) {
      const targetState = !allFilesSelected;
      childFiles.forEach((f) => {
        const cur = isChildSelected ? isChildSelected(f) : false;
        if (cur !== targetState) onToggleChild(f);
      });
    }
  };

  const renderChildRow = (child: CategoryChildItem, nested = false) => {
    const childSelected = isChildSelected ? isChildSelected(child) : false;
    return (
      <div
        key={child.path}
        role="button"
        tabIndex={0}
        className={`clean-child-row ${childSelected ? 'selected-row' : ''}`}
        style={nested ? { paddingLeft: 32 } : undefined}
        title={child.path}
        onClick={(e) => {
          e.stopPropagation();
          onToggleChild?.(child);
        }}
        onKeyDown={(e) => handleKeyboardActivate(e, () => onToggleChild?.(child))}
        onDoubleClick={(e) => {
          e.stopPropagation();
          onDoubleClickChild?.(child);
        }}
      >
        <div className="clean-child-left">
          {child.is_dir ? (
            <Folder size={14} className="folder-icon" />
          ) : (
            <File size={14} className="clean-file-icon" />
          )}
          <span className="clean-child-name">{child.name}</span>
          <span className="clean-child-path">{child.path}</span>
        </div>
        <div className="clean-child-right">
          <span className="clean-child-size">
            {formatBytes(child.size_bytes, scanUnitFormat)}
          </span>
          {child.is_dir && child.file_count > 0 && (
            <span className="clean-child-count">
              {child.file_count.toLocaleString()} files
            </span>
          )}
        </div>
      </div>
    );
  };

  const cardClasses = [
    'clean-item-card',
    isSelected ? 'selected-row' : '',
    isEmpty ? 'empty' : '',
    className,
  ]
    .filter(Boolean)
    .join(' ');

  return (
    <>
      <div
        role="button"
        tabIndex={0}
        className={cardClasses}
        title={tooltip || path || description || title}
        onClick={onSelect}
        onKeyDown={(e) => handleKeyboardActivate(e, onSelect)}
      >
        <div className="clean-item-left">
          {canExpand && onToggleExpand ? (
            <button
              type="button"
              className="clean-chevron-btn"
              onClick={handleChevronClick}
              title={isExpanded ? 'Collapse folder' : 'Expand folder to see details'}
            >
              {isExpanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
            </button>
          ) : showChevronSpacer ? (
            <span className="clean-chevron-spacer" />
          ) : null}

          {icon ?? <Folder size={15} className="folder-icon" />}

          <div className="clean-item-info">
            {badges ? (
              <div className="clean-item-title-row">
                <span className="clean-item-name">{title}</span>
                {badges}
              </div>
            ) : (
              <span className="clean-item-name">{title}</span>
            )}
            {description && <span className="clean-item-desc">{description}</span>}
            {path && <span className="clean-item-path">{path}</span>}
          </div>
        </div>

        <div className="clean-item-right">
          {rightActions}
          <span className="clean-item-size">{sizeText}</span>
          <span className="clean-item-files">{subText}</span>
        </div>
      </div>

      {isExpanded && (
        <div className="clean-child-list">
          {isLoadingChildren ? (
            <div className="clean-child-status">
              <Loader2 size={13} className="spin-icon" />
              <span>{loadingChildrenText}</span>
            </div>
          ) : childrenItems.length === 0 ? (
            <div className="clean-child-status">
              <span>{emptyChildrenText}</span>
            </div>
          ) : showFileStackGroup ? (
            <>
              <div
                role="button"
                tabIndex={0}
                className={`clean-child-row ${anyFileSelected ? 'selected-row' : ''}`}
                title={`[${childFiles.length} Files in ${title}]`}
                onClick={(e) => {
                  e.stopPropagation();
                  handleToggleFilesStackSelection();
                }}
                onKeyDown={(e) => handleKeyboardActivate(e, handleToggleFilesStackSelection)}
              >
                <div className="clean-child-left">
                  <button
                    type="button"
                    className="clean-chevron-btn"
                    onClick={(e) => {
                      e.stopPropagation();
                      setFilesStackExpanded((prev) => !prev);
                    }}
                    title={filesStackExpanded ? 'Collapse files' : 'Expand files'}
                  >
                    {filesStackExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                  </button>
                  <span className="file-stack-name" style={{ fontSize: '12.5px' }}>
                    [{childFiles.length} Files in {title}]
                  </span>
                </div>
                <div className="clean-child-right">
                  <span className="clean-child-size">
                    {formatBytes(totalFilesBytes, scanUnitFormat)}
                  </span>
                  <span className="clean-child-count">
                    {childFiles.length.toLocaleString()} files
                  </span>
                </div>
              </div>

              {filesStackExpanded && childFiles.map((f) => renderChildRow(f, true))}
              {childFolders.map((dir) => renderChildRow(dir, false))}
            </>
          ) : (
            <>
              {childFolders.map((dir) => renderChildRow(dir, false))}
              {childFiles.map((f) => renderChildRow(f, false))}
            </>
          )}
        </div>
      )}
    </>
  );
};
