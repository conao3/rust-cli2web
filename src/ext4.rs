use anyhow::{Context, Result, bail};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;

pub const FILESYSTEM_UUID: &str = "c1120eb0-0000-4000-8000-000000000001";
pub const HASH_SEED: &str = "c1120eb0-0000-4000-8000-000000000002";
/// Seconds since the epoch. libext2fs treats 0 as "use the current time".
pub const TIMESTAMP: u32 = 1;

const SUPERBLOCK_OFFSET: u64 = 1024;
const SUPERBLOCK_SIZE: usize = 1024;
const MAGIC: u16 = 0xEF53;
const INCOMPAT_META_BG: u32 = 0x10;
const INCOMPAT_64BIT: u32 = 0x80;
const RO_COMPAT_GDT_CSUM: u32 = 0x10;
const RO_COMPAT_METADATA_CSUM: u32 = 0x400;
const LOST_AND_FOUND_INODE: u64 = 11;

fn u16_at(buf: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([buf[at], buf[at + 1]])
}

fn u32_at(buf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([buf[at], buf[at + 1], buf[at + 2], buf[at + 3]])
}

fn put_u32(buf: &mut [u8], at: usize, value: u32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

fn normalize_superblock_times(sb: &mut [u8]) {
    // s_wtime, s_lastcheck, s_mkfs_time
    for at in [48, 64, 264] {
        put_u32(sb, at, TIMESTAMP);
    }
}

fn normalize_inode(inode: &mut [u8], number: u64) {
    const S_IFMT: u16 = 0o170000;
    const S_IFDIR: u16 = 0o040000;
    if inode.iter().all(|byte| *byte == 0) {
        return;
    }
    if u16_at(inode, 0) & S_IFMT == S_IFDIR && number != LOST_AND_FOUND_INODE {
        inode[..2].copy_from_slice(&(S_IFDIR | 0o755).to_le_bytes());
    }
    // i_uid, i_gid, i_uid_high, i_gid_high
    for at in [2, 24, 120, 122] {
        inode[at..at + 2].fill(0);
    }
    // i_atime, i_ctime, i_mtime
    for at in [8, 12, 16] {
        put_u32(inode, at, TIMESTAMP);
    }
    if inode.len() >= 156 && u16_at(inode, 128) >= 24 {
        // i_ctime_extra, i_mtime_extra, i_atime_extra, i_crtime, i_crtime_extra
        inode[132..144].fill(0);
        put_u32(inode, 144, TIMESTAMP);
        put_u32(inode, 148, 0);
    }
}

fn normalize_image(file: &File) -> Result<()> {
    let mut sb = [0u8; SUPERBLOCK_SIZE];
    file.read_exact_at(&mut sb, SUPERBLOCK_OFFSET)?;
    if u16_at(&sb, 56) != MAGIC {
        bail!("missing ext4 superblock magic");
    }
    let incompat = u32_at(&sb, 96);
    let ro_compat = u32_at(&sb, 100);
    if incompat & INCOMPAT_META_BG != 0
        || ro_compat & (RO_COMPAT_GDT_CSUM | RO_COMPAT_METADATA_CSUM) != 0
    {
        bail!("unsupported ext4 features (incompat={incompat:#x}, ro_compat={ro_compat:#x})");
    }

    let inodes = u64::from(u32_at(&sb, 0));
    let first_data_block = u64::from(u32_at(&sb, 20));
    let block_size = 1024u64 << u32_at(&sb, 24).min(6);
    let blocks_per_group = u64::from(u32_at(&sb, 32));
    let inodes_per_group = u64::from(u32_at(&sb, 40));
    let inode_size = usize::from(u16_at(&sb, 88));
    if inodes_per_group == 0 || !(128..=block_size as usize).contains(&inode_size) {
        bail!("invalid ext4 inode geometry");
    }
    let is_64bit = incompat & INCOMPAT_64BIT != 0;
    let desc_size = if is_64bit {
        usize::from(u16_at(&sb, 254)).max(64)
    } else {
        32
    };
    let uuid = sb[104..120].to_vec();

    normalize_superblock_times(&mut sb);
    file.write_all_at(&sb, SUPERBLOCK_OFFSET)?;

    let groups = inodes.div_ceil(inodes_per_group);
    let mut desc = vec![0u8; desc_size];
    let mut table = vec![0u8; inodes_per_group as usize * inode_size];
    for group in 0..groups {
        if group > 0 {
            let backup_at = (first_data_block + group * blocks_per_group) * block_size;
            let mut backup = [0u8; SUPERBLOCK_SIZE];
            file.read_exact_at(&mut backup, backup_at)?;
            if u16_at(&backup, 56) == MAGIC && backup[104..120] == uuid[..] {
                normalize_superblock_times(&mut backup);
                file.write_all_at(&backup, backup_at)?;
            }
        }

        let desc_at = (first_data_block + 1) * block_size + group * desc_size as u64;
        file.read_exact_at(&mut desc, desc_at)?;
        let mut table_block = u64::from(u32_at(&desc, 8));
        if is_64bit {
            table_block |= u64::from(u32_at(&desc, 40)) << 32;
        }
        let table_at = table_block * block_size;
        file.read_exact_at(&mut table, table_at)?;
        for (index, inode) in table.chunks_exact_mut(inode_size).enumerate() {
            normalize_inode(inode, group * inodes_per_group + index as u64 + 1);
        }
        file.write_all_at(&table, table_at)?;
    }
    Ok(())
}

/// Sets every inode to root ownership and a fixed time, and every directory to mode 0755.
pub fn normalize_metadata(path: &Path) -> Result<()> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    normalize_image(&file).with_context(|| format!("normalize ext4 metadata in {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_inode_resets_owner_and_times_and_keeps_content_fields() {
        let mut inode = vec![0xAAu8; 256];
        inode[..2].copy_from_slice(&0o100644u16.to_le_bytes());
        inode[128..130].copy_from_slice(&32u16.to_le_bytes());
        normalize_inode(&mut inode, 12);
        assert_eq!(u16_at(&inode, 0), 0o100644);
        for at in [2, 24, 120, 122] {
            assert_eq!(u16_at(&inode, at), 0, "offset {at}");
        }
        for at in [8, 12, 16, 144] {
            assert_eq!(u32_at(&inode, at), TIMESTAMP, "offset {at}");
        }
        assert_eq!(inode[4..8], [0xAA; 4]);
        assert_eq!(inode[40..100], [0xAA; 60]);

        let mut unused = vec![0u8; 256];
        normalize_inode(&mut unused, 13);
        assert!(unused.iter().all(|byte| *byte == 0));
    }

    #[test]
    fn normalize_metadata_rejects_non_ext4_images() {
        let file = tempfile::NamedTempFile::new().unwrap();
        file.as_file().set_len(4096).unwrap();
        assert!(normalize_metadata(file.path()).is_err());
    }
}
