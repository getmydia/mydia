# Custom Themes

Mydia ships with a set of built-in themes. If none of them suits your server,
you can import your own from the daisyUI theme generator, and everyone on the
instance can then pick it for their light or dark appearance.

Importing, renaming, exporting and deleting themes is an admin task. Picking a
theme is up to each user.

## Make a Theme

1. Open the [daisyUI theme generator](https://daisyui.com/theme-generator/)
2. Adjust the colors, radius, and other options until you like the result
3. Copy the CSS block it gives you

## Import It

1. Navigate to **Admin > Settings > Themes**
2. Click **Import theme**
3. Paste the CSS into **Theme CSS**, or use **Or upload a .css file** (64 KB at most)
4. Check the preview, then click **Import**

Mydia accepts the generator's "copy CSS" block (`@plugin "daisyui/theme" { ... }`),
a bare list of variables, or a `[data-theme="..."] { ... }` block.

If a theme with the same name already exists, Mydia asks whether to replace it.
Use the pencil icon on a theme's row to rename it.

### What Is Kept

Only daisyUI's theme variables are kept: colors, radius, size, border, depth and
noise. Anything else in the CSS, such as fonts or gradients, is not applied, and
the import preview lists what was ignored.

A theme's `color-scheme` decides where it shows up. Light themes appear in the
light slot and dark themes in the dark slot.

## Pick It

Every user chooses their own theme on their profile, under **Appearance**:
**Light theme** and **Dark theme**. Imported themes appear next to the built-in
ones. Other browser tabs that were already open will show a new theme after a
page reload.

## Export and Share

Click **Export as CSS** on a theme's row to download it in the same format the
generator gives you. You can send the file to another Mydia admin, or open it
in the generator to keep tweaking.

## Delete a Theme

Click **Delete** on a theme's row. Mydia tells you how many users picked it. Those
users go back to the default theme for that slot.
