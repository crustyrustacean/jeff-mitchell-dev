Weekly Hacker News Rust Digest
==============================

Paste this into the Gemini Agent schedule. The two URLs work once the changes
are on trunk.

--- (everything below this line is the prompt) ---

Create this week's Hacker News Rust Digest as a Markdown file.

1. Fetch this template and follow every rule in the comment block at its top:
   https://raw.githubusercontent.com/crustyrustacean/jeff-mitchell-dev/trunk/templates/digest.md

2. Research the week's top Rust stories on Hacker News. Pick 4 to 6.

3. Write the digest by filling in the template. Replace every <placeholder>,
   and delete the comment block. Keep the frontmatter key names, their order,
   and their punctuation exactly as the template gives them. The first line
   and the closing line of the frontmatter are exactly three plus signs, with
   no space before or after.

4. Name the file exactly as the template's FILENAME rule says, ending in .md.

5. Check your own work before handing it over. Fetch this script:
   https://raw.githubusercontent.com/crustyrustacean/jeff-mitchell-dev/trunk/scripts/check_frontmatter.py
   then run it against the file you wrote:

       python3 check_frontmatter.py <the-file>.md

   If it prints a line starting with "frontmatter:" that names a problem,
   fix the file and run it again. Only continue once it prints
   "1 file(s) ok". If you cannot run Python, compare your frontmatter against
   rules 1 and 4 in the template line by line instead, and say so.

6. Save the finished .md file to the usual Google Drive folder. Keep it a
   plain .md file; do not convert it to a Google Doc.
