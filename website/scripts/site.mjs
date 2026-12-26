// Where the site is served: GitHub Pages of the repository. For an own domain set BASE to '/'.
export const SITE = 'https://shamir-db.github.io';
export const BASE = '/shamir-db/';

/** A root-absolute path of the site, under the base. */
export const withBase = (path) => BASE + path.slice(1);
