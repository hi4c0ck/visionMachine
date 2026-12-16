/**
 * Unit tests for drag-and-drop import helpers (S12): droppable type gate,
 * transfer filtering, File -> data URI encoding.
 */
import { describe, it, expect } from 'vitest';
import {
  isDroppableImageType,
  imageFilesFromTransfer,
  fileToDataUri,
} from '../../src/lib/localImage';

describe('isDroppableImageType', () => {
  it('accepts the picker formats (png/jpeg/webp) plus gif', () => {
    expect(isDroppableImageType('image/png')).toBe(true);
    expect(isDroppableImageType('image/jpeg')).toBe(true);
    expect(isDroppableImageType('image/webp')).toBe(true);
    expect(isDroppableImageType('image/gif')).toBe(true);
  });

  it('rejects other types and is case-insensitive', () => {
    expect(isDroppableImageType('image/svg+xml')).toBe(false);
    expect(isDroppableImageType('image/tiff')).toBe(false);
    expect(isDroppableImageType('text/plain')).toBe(false);
    expect(isDroppableImageType('')).toBe(false);
    expect(isDroppableImageType('IMAGE/PNG')).toBe(true);
  });
});

describe('imageFilesFromTransfer', () => {
  it('keeps only droppable images, preserving order', () => {
    const files = [
      new File(['a'], 'a.png', { type: 'image/png' }),
      new File(['b'], 'b.txt', { type: 'text/plain' }),
      new File(['c'], 'c.webp', { type: 'image/webp' }),
    ];
    const out = imageFilesFromTransfer({ files });
    expect(out.map((f) => f.name)).toEqual(['a.png', 'c.webp']);
  });

  it('null/undefined/file-less transfers yield no files', () => {
    expect(imageFilesFromTransfer(null)).toEqual([]);
    expect(imageFilesFromTransfer(undefined)).toEqual([]);
    expect(imageFilesFromTransfer({})).toEqual([]);
  });
});

describe('fileToDataUri', () => {
  it('encodes bytes as a base64 data URI with the file mime', async () => {
    const file = new File(['hello'], 'a.png', { type: 'image/png' });
    await expect(fileToDataUri(file)).resolves.toBe('data:image/png;base64,aGVsbG8=');
  });

  it('falls back to image/png when the File has no type', async () => {
    const file = new File(['x'], 'a.bin');
    await expect(fileToDataUri(file)).resolves.toBe('data:image/png;base64,eA==');
  });
});
