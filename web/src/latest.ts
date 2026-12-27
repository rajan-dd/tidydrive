/** For answers that can come late: each `ask()` starts a new request and gives a check that says
 *  whether it is still the newest one. No import, so that node can test it. */
export function latest(): () => () => boolean {
  let n = 0;
  return () => {
    const mine = ++n;
    return () => mine === n;
  };
}
