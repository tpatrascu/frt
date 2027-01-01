# Changed for FRT

This is `vello_cpu` 0.4.0, which draws all text and shapes of the apps. Its atlas keeps the letters that were
drawn before. Three numbers are different, in `src/render.rs` and `src/text.rs`: a page of the atlas has
512 × 512 pixels instead of 4096 × 4096, and there are up to 64 pages instead of 8.

If a frame has a letter that is not in the atlas, `vello_cpu` reads and writes all pixels of the page to add
it. With the large page, such a frame took 11 ms, and with the small one it takes 1.3 ms. The limit of FRT is
2 ms. Each app also needed 64 MiB for the first letter. A letter that is larger than a page is drawn without
the atlas.

With a new version of Masonry, copy the version that it needs again, and change the numbers again, unless
they can be set from outside by then. The examples of `vello_cpu` are not copied.

---

`vello_cpu` is by the Vello authors, from <https://github.com/linebender/vello>, under Apache 2.0 or MIT.
