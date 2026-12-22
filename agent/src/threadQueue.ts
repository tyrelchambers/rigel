/**
 * Concurrency primitives for the chat path, which runs beside the incident loop
 * instead of inside it.
 *
 * `ThreadQueue` runs tasks for the same key one after another (a chat thread
 * resumes one CLI session, so its turns must not overlap) while different keys
 * run side by side. `Mutex` serializes the read-modify-write of the state
 * ConfigMap between the incident tick and a chat turn.
 */

export class ThreadQueue {
  private readonly tails = new Map<string, Promise<void>>();

  /** Queue `task` behind whatever `key` is already running. Never throws; a
   *  failed task is the task's own business to report. */
  run(key: string, task: () => Promise<void>): void {
    const prev = this.tails.get(key) ?? Promise.resolve();
    const next = prev.then(task).catch(() => {});
    this.tails.set(key, next);
    void next.then(() => {
      if (this.tails.get(key) === next) this.tails.delete(key);
    });
  }

  /** Is anything queued or running for `key`? */
  busy(key: string): boolean {
    return this.tails.has(key);
  }

  /** Resolves once every queued task has finished (used by shutdown and tests). */
  async idle(): Promise<void> {
    while (this.tails.size > 0) await Promise.all([...this.tails.values()]);
  }
}

export class Mutex {
  private tail: Promise<void> = Promise.resolve();

  /** Run `fn` once every earlier holder has finished. */
  run<T>(fn: () => Promise<T>): Promise<T> {
    const result = this.tail.then(fn);
    this.tail = result.then(() => {}, () => {});
    return result;
  }
}
