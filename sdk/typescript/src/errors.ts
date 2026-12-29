/** The server refused a request. `code` stays the same between versions, and the message can change. */
export class SmortboxError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
    message: string,
  ) {
    super(message);
    this.name = "SmortboxError";
  }
}
