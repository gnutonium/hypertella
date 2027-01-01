//! Shared by the router and the offline overlay simulator.
pub const LINK_ATTEMPTS: u8 = 3;
pub(crate) const LINK_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
pub const ROUNDS: [(u8, u16); 3] = [(1, 16), (2, 64), (3, 256)];
pub const TARGET: usize = 10;
pub const MESH_FANOUT: usize = 4;

pub struct Split {
    pub leaves: usize,
    pub mesh: Vec<u16>,
}
/// Each child consumes one credit on receipt. Terminal leaves get exactly
/// one credit. When possible, reserve half the available work for the mesh.
pub fn split(credits: u16, leaves: usize, mesh: usize) -> Split {
    let available = usize::from(credits);
    let leaves = leaves.min(if mesh == 0 { available } else { available / 2 });
    let left = available - leaves;
    let count = mesh.min(MESH_FANOUT).min(left);
    let mesh = (0..count)
        .map(|i| (left / count + usize::from(i < left % count)) as u16)
        .collect();
    Split { leaves, mesh }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn never_mint_credits() {
        for n in 0..=256 {
            for (leaf, mesh) in [(0, 0), (0, 40), (100, 0), (100, 40), (1, 2)] {
                let s = split(n, leaf, mesh);
                assert!(s.leaves <= leaf && s.mesh.len() <= mesh.min(4));
                assert!(s.mesh.iter().all(|x| *x > 0));
                assert!(s.leaves + s.mesh.iter().map(|&x| x as usize).sum::<usize>() <= n as usize);
            }
        }
    }
}
