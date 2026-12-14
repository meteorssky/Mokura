// 瀏覽器本機草稿（W4、WEB-07）：自動存檔只寫 IndexedDB，按下儲存才送到伺服器。
// 以「路徑＋編輯起點的 hash」為鍵，起點不同就是另一份，舊草稿不會被蓋掉。

export interface Draft {
  path: string;
  /** 編輯起點的內容 hash */
  base: string;
  /** 編輯器中的文字（換行為 `\n`） */
  text: string;
  /** 毫秒 */
  saved: number;
}

const DATABASE = "mokura";
const STORE = "drafts";

function done<T>(request: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
}

export class Drafts {
  private db: Promise<IDBDatabase>;

  constructor(factory: IDBFactory = indexedDB) {
    const request = factory.open(DATABASE, 1);
    request.onupgradeneeded = () => {
      request.result.createObjectStore(STORE, { keyPath: ["path", "base"] });
    };
    this.db = done(request);
  }

  private async run<T>(
    mode: IDBTransactionMode,
    work: (store: IDBObjectStore) => IDBRequest<T>,
  ): Promise<T> {
    const db = await this.db;
    const transaction = db.transaction(STORE, mode);
    const request = work(transaction.objectStore(STORE));
    return new Promise((resolve, reject) => {
      // 交易完成才算寫入
      transaction.oncomplete = () => resolve(request.result);
      transaction.onerror = () => reject(transaction.error);
      transaction.onabort = () => reject(transaction.error);
    });
  }

  async put(draft: Draft): Promise<void> {
    await this.run("readwrite", (store) => store.put(draft));
  }

  async remove(path: string, base: string): Promise<void> {
    await this.run("readwrite", (store) => store.delete([path, base]));
  }

  /** 全部草稿，新的在前 */
  async all(): Promise<Draft[]> {
    const drafts = (await this.run("readonly", (store) => store.getAll())) as Draft[];
    return drafts.sort((a, b) => b.saved - a.saved);
  }

  async forPath(path: string): Promise<Draft[]> {
    return (await this.all()).filter((draft) => draft.path === path);
  }

  /** 改名或移動後草稿跟著走（資料夾一併處理） */
  async relocate(from: string, to: string): Promise<void> {
    for (const draft of await this.all()) {
      if (draft.path !== from && !draft.path.startsWith(from + "/")) continue;
      await this.put({ ...draft, path: to + draft.path.slice(from.length) });
      await this.remove(draft.path, draft.base);
    }
  }
}
