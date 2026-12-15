# `POTFILES` now lists the Rust sources of the GPUI tree; the GTK `.ui` files it
# used to reference are gone. The `glib` preset's keywords (`_`, `N_`, `C_`, …)
# do not match this tree, so extraction is driven by the macros the code
# actually uses: `t!` / `t_fmt!` (see `tsukimi-platform/src/i18n.rs`) and the
# plain `gettext(...)` calls.
#
# `--language=Rust` is required: `xgettext` would otherwise skip these files,
# and the Rust parser only recognises `gettext(`-style calls, which is why the
# `t!` family is declared as keywords below.
#
# `--from-code=UTF-8` and `--add-comments` match the old preset. `--omit-header`
# is dropped so the POT carries a proper header, which `msgmerge` needs to keep
# the plural forms of the existing catalogues.
i18n.gettext(
  'tsukimi',
  args: [
    '--language=Rust',
    '--from-code=UTF-8',
    '--add-comments=TRANSLATORS:',
    # The helper functions and their macro forms.
    '--keyword=t',
    '--keyword=t_fmt:1',
    '--keyword=tn:1,2',
    '--keyword=tctxt:1c,2',
    '--keyword=t_error:1',
    '--keyword=t_dynamic:1',
    # So a rust-format string is not mistaken for a printf format.
    '--flag=t:1:pass-rust-format',
    '--flag=t_fmt:1:pass-rust-format',
  ],
)
