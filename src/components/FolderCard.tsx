import React from 'react';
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
  onDoubleClickChild?: (child: CategoryChildItem) => void;
  scanUnitFormat?: 'adaptive' | 'iec';
}

/**
 * Unified Fluent Dark card with single-click selection, arrow-click folder expansion,
 * and granular child row rendering.
 */
export const FolderCard: React.FC<FolderCardProps> = ({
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
  onDoubleClickChild,
  scanUnitFormat,
}) => {
  const showChevronSpacer = reserveChevronSpace ?? !!onToggleExpand;

  const handleChevronClick = (e: React.MouseEvent) => {
    e.stopPropagation();
    onToggleExpand?.();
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
          ) : (
            childrenItems.map((child) => {
              const childSelected = isChildSelected ? isChildSelected(child) : false;
              return (
                <div
                  key={child.path}
                  role="button"
                  tabIndex={0}
                  className={`clean-child-row ${childSelected ? 'selected-row' : ''}`}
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
            })
          )}
        </div>
      )}
    </>
  );
};
