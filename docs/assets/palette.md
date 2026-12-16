# Slug colour palette

The colours used by the logo, the badges and [sluglang.org](https://sluglang.org/),
for anything that should look like Slug: pages, slides, badges and merchandise.

## Brand colours

| Name | Hex | RGB | Use |
| --- | --- | --- | --- |
| Logo lime | `#b9ee82` | 185, 238, 130 | Logo tile and badges |
| Accent lime | `#c3f36b` | 195, 243, 107 | Website highlights, buttons and accents on dark backgrounds |
| Logo ink | `#112115` | 17, 33, 21 | The logo mark on lime |
| Navy | `#102235` | 16, 34, 53 | Dark panels, code blocks and badge backgrounds |
| Deep navy | `#0e1f30` | 14, 31, 48 | Home page hero and social card background |

The two limes are close but not the same. Use logo lime with the mark and
accent lime for text and controls on the website.

## Website colours

### Light background

| Hex | Use |
| --- | --- |
| `#ffffff` | Page background |
| `#f4f7fa` | Washed panels and table headings |
| `#dfe6ed` | Borders and rules |
| `#132438` | Body text and headings |
| `#526172` | Secondary text |
| `#245dc5` | Links |
| `#4f7f1f` | Green text, such as section eyebrows |
| `#eaf1df` | Selected item in navigation and search |

### Dark background

| Hex | Use |
| --- | --- |
| `#e6eff7` | Headings and main text |
| `#dce8f2` | Code |
| `#b9c9d8` | Secondary text |
| `#a3b4c4` | Captions and code comments |
| `#2b4258` | Borders |
| `#0b1826` | Program output panel |
| `#24483f` | Green glow behind the hero |

### Syntax highlighting

For code on navy.

| Hex | Token |
| --- | --- |
| `#cba8ff` | Keyword |
| `#b7e88c` | String |
| `#f5c078` | Number |
| `#8dccf4` | Operator |
| `#a3b4c4` | Comment |
| `#ff9a8a` | Errors in program output |

## Contrast

| Text | Background | Ratio |
| --- | --- | --- |
| `#112115` logo ink | `#b9ee82` logo lime | 12.5:1 |
| `#b9ee82` logo lime | `#102235` navy | 12.0:1 |
| `#c3f36b` accent lime | `#102235` navy | 12.6:1 |
| `#e6eff7` light text | `#102235` navy | 13.9:1 |
| `#132438` body text | `#ffffff` white | 15.7:1 |
| `#4f7f1f` green text | `#ffffff` white | 4.8:1 |
| `#b9ee82` logo lime | `#ffffff` white | 1.3:1 |

Do not put either lime on white or another light background: it is close to
invisible. Use the lime tile with the ink mark, or `#4f7f1f` for green text.

## Sources

When a colour changes, update this page to match:

- [Logo](slug-logo.svg) (takes the surrounding text colour) and [favicon](favicon.svg)
- [Badge](slug-powered.svg) and [light badge](slug-powered-light.svg)
- `website/assets/home.css`
- [`themes/slug-docs/assets/site.css`](https://github.com/sluglang/ssg/blob/master/themes/slug-docs/assets/site.css) in SSG, which the website fetches as a theme
- `website/social-card.html`
