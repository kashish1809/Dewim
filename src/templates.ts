import { call } from "./api";
import { giveBack } from "./dialog";
import { join, nameProblem, slashes } from "./paths";
import { h, type App } from "./types";

interface Template {
  name: string;
  ext: string;
  text: string;
}

const tex = String.raw;

export const TEMPLATES: Template[] = [
  { name: "LaTeX article", ext: ".tex", text: tex`\documentclass[11pt,a4paper]{article}
\usepackage[T1]{fontenc}
\usepackage{amsmath}
\usepackage{graphicx}
\usepackage[margin=2.5cm]{geometry}
\usepackage{hyperref}

\title{Title}
\author{Author}
\date{\today}

\begin{document}
\maketitle

\begin{abstract}
Summary of the article.
\end{abstract}

\section{Introduction}
Start here.

\section{Results}
Refer to equations by label, as in~\eqref{eq:example}.
\begin{equation}
  \label{eq:example}
  a^2 + b^2 = c^2
\end{equation}

\section{Conclusion}

\end{document}
` },
  { name: "LaTeX report", ext: ".tex", text: tex`\documentclass[11pt,a4paper]{report}
\usepackage[T1]{fontenc}
\usepackage{amsmath}
\usepackage{graphicx}
\usepackage[margin=2.5cm]{geometry}
\usepackage{hyperref}

\title{Title}
\author{Author}
\date{\today}

\begin{document}
\maketitle

\begin{abstract}
Summary of the report.
\end{abstract}

\tableofcontents

\chapter{Introduction}
\section{Background}
Start here.

\chapter{Method}

\chapter{Results}

\chapter{Conclusion}

\end{document}
` },
  { name: "Beamer slides", ext: ".tex", text: tex`\documentclass[aspectratio=169]{beamer}
\usetheme{Madrid}

\title{Title}
\author{Author}
\institute{Institute}
\date{\today}

\begin{document}

\begin{frame}
  \titlepage
\end{frame}

\begin{frame}{Outline}
  \tableofcontents
\end{frame}

\section{Introduction}

\begin{frame}{Introduction}
  \begin{itemize}
    \item First point
    \item Second point
  \end{itemize}
\end{frame}

\section{Conclusion}

\begin{frame}{Conclusion}
  \begin{block}{Main result}
    Say it in one sentence.
  \end{block}
\end{frame}

\end{document}
` },
  { name: "LaTeX letter", ext: ".tex", text: tex`\documentclass[11pt,a4paper]{letter}
\usepackage[T1]{fontenc}

\signature{Your name}
\address{Your street \\ Your city}
\date{\today}

\begin{document}

\begin{letter}{Recipient \\ Street \\ City}
\opening{Dear Sir or Madam,}

Write the letter here.

\closing{Yours faithfully,}
\end{letter}

\end{document}
` },
  { name: "IEEE conference paper", ext: ".tex", text: tex`\documentclass[conference]{IEEEtran}
\usepackage[T1]{fontenc}
\usepackage{cite}
\usepackage{amsmath}
\usepackage{graphicx}

\begin{document}

\title{Paper Title}
\author{\IEEEauthorblockN{First Author}
\IEEEauthorblockA{Department\\
Organization\\
City, Country\\
Email: first.author@example.com}}
\maketitle

\begin{abstract}
Summary of the paper.
\end{abstract}

\begin{IEEEkeywords}
first keyword, second keyword
\end{IEEEkeywords}

\section{Introduction}
Earlier work~\cite{example} is the starting point.

\section{Method}

\section{Results}

\section{Conclusion}

\begin{thebibliography}{1}
\bibitem{example}
A.~Author, ''Title of the article,'' \emph{Journal}, vol.~1, no.~1, pp.~1--10, 2024.
\end{thebibliography}

\end{document}
`.replace("''Title", "``Title") },
  { name: "Markdown notes", ext: ".md", text: `# Notes

## Summary

## Details

- First point
- Second point

## To do

- [ ] First task
` },
  { name: "Empty notebook", ext: ".ipynb", text: JSON.stringify({
    cells: [{ cell_type: "code", execution_count: null, id: "first", metadata: {}, outputs: [], source: [] }],
    metadata: { kernelspec: { display_name: "Python 3", language: "python", name: "python3" }, language_info: { name: "python" } },
    nbformat: 4,
    nbformat_minor: 5,
  }, null, 1) + "\n" },
];

/** Ask for a template and a file name; null when cancelled. */
function choose(): Promise<{ template: Template; name: string } | null> {
  return new Promise((resolve) => {
    const before = document.activeElement as HTMLElement | null;
    const radios = TEMPLATES.map((t, i) => h("input", { type: "radio", name: "template", value: String(i), checked: i === 0 }));
    const name = h("input", { required: true, value: "untitled.tex", "aria-label": "File name", autocomplete: "off" });
    name.oninput = () => {
      name.setCustomValidity(nameProblem(name.value.trim()));
      if (nameProblem(name.value.trim(), true)) name.reportValidity();
    };
    const picked = () => TEMPLATES[radios.findIndex((r) => r.checked)];
    for (const r of radios) r.onchange = () => (name.value = name.value.replace(/(\.(tex|md|ipynb))?$/i, picked().ext));
    const rows = TEMPLATES.map((t, i) => {
      const row = h("label", {}, radios[i], ` ${t.name}`);
      radios[i].style.width = "auto"; // text fields in dialogs are full width
      row.style.display = "block";
      row.style.padding = "2px 0";
      return row;
    });
    const dialog = h("dialog", { class: "ask", "aria-label": "New file from template" },
      h("form", { method: "dialog" },
        h("p", {}, "New file from template"),
        h("div", { role: "radiogroup", "aria-label": "Template" }, ...rows),
        h("p", { style: "margin-top: 12px" }, "File name"),
        name,
        h("footer", {},
          h("button", { type: "button", class: "flat", onclick: () => dialog.close("") }, "Cancel"),
          h("button", { value: "ok" }, "Create"))));
    dialog.addEventListener("keydown", (e) => e.stopPropagation());
    dialog.onclose = () => {
      dialog.remove();
      giveBack(before);
      resolve(dialog.returnValue === "ok" && name.value.trim() ? { template: picked(), name: name.value.trim() } : null);
    };
    document.body.append(dialog);
    dialog.showModal();
    radios[0].focus();
  });
}

export function init(app: App): void {
  app.addCommand({ id: "file.new_from_template", title: "New file from template", run: async () => {
    const root = app.root();
    if (!root) return app.toast("Open a folder first.", "error");
    const chosen = await choose();
    if (!chosen) return;
    const { template } = chosen;
    const name = chosen.name.toLowerCase().endsWith(template.ext) ? chosen.name : chosen.name + template.ext;
    if (name.split(/[\\/]/).includes("..")) return app.toast("The file must be inside the open folder.", "error");
    const path = join(root, slashes(name));
    try {
      // Fails when the file exists, so nothing is ever overwritten.
      await call("files.create_file", { path });
    } catch (err) {
      const text = (err as Error).message;
      return app.toast(/exists/i.test(text) ? `${name} already exists. Choose another name.` : `Couldn't create ${name}: ${text}`, "error");
    }
    await call("files.write", { path, text: template.text });
    window.dispatchEvent(new Event("files-changed"));
    await app.openFile(path);
  } });
}
