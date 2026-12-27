/** Says once that a job ended while the page looked at it. What was seen last is kept with the
 *  place it was of (a drive's part, a share): an old job of another place never reads as one that
 *  ended just now. One for each kind of job. */
export class JobEnd {
  private at = "";
  private last = "";
  /** The job pressed here, until the page sees it: a late answer about the one before it is
   *  never taken for this one (Stage 1 UI review #6). */
  private pressedId: number | null = null;

  /** A job started here: its end is said even when it ends before the page first sees it run. */
  pressed(id: number): void {
    this.last = "pressed";
    this.pressedId = id;
  }

  /** The job of the place on show now. True when it is in another state than at the last look at
   *  this same place: then its end, if it is one, is news. */
  news(at: string, job: { id: number; state: string } | null): boolean {
    const now = job ? `${job.id}:${job.state}` : "";
    if (at !== this.at) {
      this.at = at;
      this.last = now;
      this.pressedId = null;
      return false;
    }
    if (this.pressedId !== null && job?.id !== this.pressedId) return false;
    const is = this.last !== "" && now !== this.last;
    this.pressedId = null;
    this.last = now;
    return is;
  }
}
