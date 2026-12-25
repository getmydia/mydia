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

1. Navigate to **Admin > System > Settings** and scroll to the **Themes** section
2. Click **Import theme**
3. Paste the CSS into **Theme CSS**, or use **Or upload a .css file** (64 KB at most)
4. Check the preview, then click **Import**

Mydia accepts the generator's "copy CSS" block (`@plugin "daisyui/theme" { ... }`),
a bare list of variables with a `name: "...";` line, or a
`[data-theme="..."] { ... }` block.

If a theme with the same name already exists, Mydia asks whether to replace it.
An instance holds at most 50 custom themes; delete one before importing another.

Each theme's row has three icon buttons; hover one to see its name.

- **Rename** (pencil) changes the name everyone sees
- **Export as CSS** (download arrow) downloads the theme
- **Delete** (trash can) removes it

A name can't contain `;`, `{`, `}`, `\` or control characters.

### What Is Kept

Only daisyUI's theme variables are kept: colors, radius, size, border, depth and
noise. Anything else in the CSS, such as fonts or gradients, is not applied, and
the import preview lists what was ignored.

All 20 colors are required, which the generator's block always has. If radius,
size, border, depth or noise are left out, daisyUI's defaults are used.

A theme's `color-scheme` decides where it shows up. Light themes appear in the
light slot and dark themes in the dark slot.

## Pick It

Every user chooses their own theme on their profile, under **Appearance**:
**Light theme** and **Dark theme**. Imported themes appear next to the built-in
ones. Other browser tabs that were already open will show a new theme after a
page reload.

## Export and Share

Click the **Export as CSS** icon on a theme's row to download it in the same
format the generator gives you. You can share the file, and another Mydia admin
can import it on their instance.

## Delete a Theme

Click the **Delete** icon on a theme's row. Mydia tells you how many users
picked it. Those users go back to the default theme for that slot.
