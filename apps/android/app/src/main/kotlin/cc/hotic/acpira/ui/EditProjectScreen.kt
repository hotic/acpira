package cc.hotic.acpira.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.IconButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import cc.hotic.acpira.design.Lucide
import cc.hotic.acpira.design.Metrics
import cc.hotic.acpira.design.Palette
import cc.hotic.acpira.design.Type
import cc.hotic.acpira.design.readableWidth
import cc.hotic.acpira.i18n.t
import cc.hotic.acpira.model.RemoteFolder
import cc.hotic.acpira.model.folderName
import cc.hotic.acpira.store.AppModel

/**
 * Edits a project's custom name, primary folder and further folders (apps/ios Sessions/EditProjectSheet.swift,
 * packages/ui chat/ProjectDialog.tsx). The first folder is primary (sessions run there as ACP `cwd`); agents receive
 * the others as `additionalDirectories`. Nothing reaches the engine until Save.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun EditProjectScreen(model: AppModel, cwd: String) {
  val lists = model.lists
  val initialMeta = remember(cwd) { lists.projectMeta[cwd] }
  var name by remember(cwd) { mutableStateOf(initialMeta?.name.orEmpty()) }
  var folders by remember(cwd) {
    val extra = initialMeta?.extra.orEmpty().filter { it.isNotEmpty() && it != cwd }
    mutableStateOf(listOf(cwd) + extra)
  }
  var addMenu by remember { mutableStateOf(false) }
  var picking by remember { mutableStateOf(false) }

  val primary = folders.firstOrNull()
  val otherFolders = remember(lists.listedProjects, lists.projectMeta, folders) {
    val taken = folders.toHashSet()
    val out = ArrayList<String>()
    for (project in lists.listedProjects) {
      for (f in lists.projectFolders(project)) {
        if (f.isNotEmpty() && taken.add(f)) out.add(f)
      }
    }
    out
  }

  val append: (String) -> Unit = { raw ->
    val f = raw.trim()
    if (f.isNotEmpty() && f !in folders) folders = folders + f
  }
  val makePrimary: (String) -> Unit = { f ->
    folders = listOf(f) + folders.filter { it != f }
  }
  val remove: (String) -> Unit = { f ->
    if (folders.size > 1) folders = folders.filter { it != f }
  }
  val save = {
    primary?.let { p ->
      lists.editProject(cwd, p, name.trim().takeIf { it.isNotEmpty() }, folders.drop(1))
      model.pop()
    }
  }

  Box(Modifier.fillMaxSize()) {
    Scaffold(
      containerColor = Palette.formPage,
      topBar = {
        TopAppBar(
          title = { Text(t("session.project.editTitle"), fontSize = Type.barTitle, fontWeight = FontWeight.SemiBold) },
          navigationIcon = { LeadButton("project.edit.back") { model.pop() } },
          actions = {
            TextButton(onClick = { save() }, enabled = primary != null, modifier = Modifier.testTag("project.edit.save")) {
              Text(t("mobile.save"), color = if (primary != null) Palette.fg1 else Palette.fg3, fontWeight = FontWeight.Medium)
            }
          },
          colors = TopAppBarDefaults.topAppBarColors(containerColor = Palette.formPage),
        )
      },
    ) { padding ->
      Column(
        Modifier
          .fillMaxSize()
          .padding(top = padding.calculateTopPadding())
          .verticalScroll(rememberScrollState())
          .readableWidth()
          .padding(horizontal = Metrics.pad)
          .imePadding()
          .navigationBarsPadding()
          .padding(bottom = Metrics.pad),
        verticalArrangement = Arrangement.spacedBy(Metrics.s6),
      ) {
        val placeholder = primary?.let { folderName(RemoteFolder.parse(it)?.path ?: it) } ?: t("session.project.name")
        FormSection(t("session.project.name")) {
          TextInput(name, { name = it }, placeholder, tag = "project.edit.name", onDone = { save() })
        }

        FormSection(t("session.project.folders"), footer = t("session.project.foldersDesc")) {
          folders.forEachIndexed { i, folder ->
            if (i > 0) RowRule(lead = true)
            FolderRow(
              folder = folder,
              primary = folder == primary,
              canRemove = folders.size > 1,
              onMakePrimary = { makePrimary(folder) },
              onRemove = { remove(folder) },
            )
          }
          RowRule(lead = true)
          Box {
            Row(
              verticalAlignment = Alignment.CenterVertically,
              horizontalArrangement = Arrangement.spacedBy(Metrics.gap),
              modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = Metrics.formRowHeight)
                .clickable { if (otherFolders.isEmpty()) picking = true else addMenu = true }
                .padding(horizontal = Metrics.pad)
                .testTag("project.edit.addFolder"),
            ) {
              Lucide("folderPlus", Palette.fg2, size = Metrics.rowMark)
              Text(t("session.project.addFolder"), color = Palette.fg1, fontSize = Type.text1)
            }
            AppMenu(
              expanded = addMenu,
              onDismiss = { addMenu = false },
              modifier = Modifier.heightIn(max = Metrics.menuRow * ADD_MENU_ROWS),
            ) {
              AppMenuItem(
                t("mobile.projects.add"),
                onClick = { addMenu = false; picking = true },
                icon = { MenuGlyph("folderPlus") },
                modifier = Modifier.testTag("project.edit.browse"),
              )
              if (otherFolders.isNotEmpty()) {
                AppMenuGap()
                for (candidate in otherFolders) {
                  val parsed = RemoteFolder.parse(candidate)
                  val path = parsed?.path ?: candidate
                  val sub = if (parsed != null) "${parsed.alias} · $path" else path
                  AppMenuItem(
                    folderName(path),
                    subtitle = sub,
                    onClick = { addMenu = false; append(candidate) },
                    icon = { MenuGlyph(if (parsed == null) "folder" else "globe") },
                    modifier = Modifier.testTag("project.edit.existing:$candidate"),
                  )
                }
              }
            }
          }
        }

        FormSection(null) {
          Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier
              .fillMaxWidth()
              .heightIn(min = Metrics.formRowHeight)
              .clickable {
                lists.removeProject(cwd)
                model.pop()
              }
              .padding(horizontal = Metrics.pad)
              .testTag("project.edit.remove"),
          ) {
            Text(t("session.project.remove"), color = Palette.danger, fontSize = Type.text1)
          }
        }
      }
    }

    PickFolder(model, picking, onClose = { picking = false }, onPick = append)
  }
}

@Composable
private fun FolderRow(
  folder: String,
  primary: Boolean,
  canRemove: Boolean,
  onMakePrimary: () -> Unit,
  onRemove: () -> Unit,
) {
  val remote = RemoteFolder.parse(folder)
  val path = remote?.path ?: folder
  val detail = if (remote != null) "${remote.alias} · $path" else path
  Row(
    verticalAlignment = Alignment.CenterVertically,
    horizontalArrangement = Arrangement.spacedBy(Metrics.gap),
    modifier = Modifier
      .fillMaxWidth()
      .heightIn(min = Metrics.formRowHeight)
      .padding(start = Metrics.pad, end = if (canRemove) Metrics.s2 else Metrics.pad, top = Metrics.s2, bottom = Metrics.s2)
      .testTag("project.edit.folder:$folder"),
  ) {
    Lucide(if (remote == null) "folder" else "globe", Palette.fg3, size = Metrics.rowMark)
    Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(Metrics.s0_5)) {
      Text(folderName(path), color = Palette.fg1, fontSize = Type.field, lineHeight = Type.fieldLine, maxLines = 1, overflow = TextOverflow.Ellipsis)
      Text(detail, color = Palette.fg3, fontSize = Type.text3, lineHeight = Type.text3Line, maxLines = 1, overflow = TextOverflow.Ellipsis)
    }
    if (primary) {
      Text(t("session.project.primary"), color = Palette.fg3, fontSize = Type.text3, maxLines = 1)
    } else {
      Box(
        Modifier
          .clip(RoundedCornerShape(Metrics.rMd))
          .clickable(onClick = onMakePrimary)
          .padding(horizontal = Metrics.s2, vertical = Metrics.s1)
          .testTag("project.edit.primary:$folder"),
      ) {
        Text(t("session.project.makePrimary"), color = Palette.fg2, fontSize = Type.text3, maxLines = 1)
      }
    }
    if (canRemove) {
      IconButton(onClick = onRemove, modifier = Modifier.testTag("project.edit.remove:$folder")) {
        Lucide("x", Palette.fg3, size = Metrics.icon, contentDescription = t("common.remove"))
      }
    }
  }
}

/** The add-folder menu's height in rows before it scrolls */
private const val ADD_MENU_ROWS = 10.5f
