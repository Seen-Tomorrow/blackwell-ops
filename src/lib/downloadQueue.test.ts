import { describe, expect, it } from 'vitest';
import {
  isCancelledDownload,
  isHaltedDownload,
  isQueueDownload,
  queueStatusRank,
} from './downloadQueue';

describe('downloadQueue status classification', () => {
  it('keeps halted (non-cancelled failed) downloads visible in the queue', () => {
    const netDrop = { status: 'failed' as const, error: 'Connection lost — check internet and click RETRY' };
    expect(isCancelledDownload(netDrop)).toBe(false);
    expect(isHaltedDownload(netDrop)).toBe(true);
    expect(isQueueDownload(netDrop)).toBe(true);
  });

  it('excludes explicitly cancelled and completed downloads from the queue', () => {
    const cancelled = { status: 'failed' as const, error: 'Cancelled' };
    const completed = { status: 'completed' as const };
    expect(isCancelledDownload(cancelled)).toBe(true);
    expect(isHaltedDownload(cancelled)).toBe(false);
    expect(isQueueDownload(cancelled)).toBe(false);
    expect(isQueueDownload(completed)).toBe(false);
  });

  it('orders running downloads first, then halted errors, then queued, then paused', () => {
    expect(queueStatusRank('downloading')).toBeLessThan(queueStatusRank('failed'));
    expect(queueStatusRank('scanning')).toBeLessThan(queueStatusRank('failed'));
    expect(queueStatusRank('failed')).toBeLessThan(queueStatusRank('queued'));
    expect(queueStatusRank('queued')).toBeLessThan(queueStatusRank('paused'));
  });
});
