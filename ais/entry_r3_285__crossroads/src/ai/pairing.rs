//! Assign a single Monk to each target. Each bidder raises the price
//! by the difference between its two best opportunities. Thus someone
//! with a second good shot gives way to one with no other target.
use std::collections::VecDeque;

pub fn assign(bids: &[Vec<(usize, i32)>], targets: usize) -> Vec<Option<usize>> {
    let mut held = vec![None; targets];
    let mut price = vec![0; targets];
    let mut queue: VecDeque<usize> = (0..bids.len()).collect();
    // Bound the work even for dozens of Monks facing just a few enemies.
    for _ in 0..bids.len()*7 {
        let Some(i)=queue.pop_front() else { break };
        let (mut gain, mut second)=(0,0);
        let mut winner=None;
        for &(j, value) in &bids[i] {
            let net=value-price[j];
            if net>gain {
                second=gain;
                gain=net;
                winner=Some(j);
            } else {
                second=second.max(net);
            }
        }
        if let Some(j)=winner {
            price[j]+=gain-second+9;
            if let Some(other)=held[j].replace(i) {queue.push_back(other);}
        }
    }
    let mut result=vec![None; bids.len()];
    for (j,id) in held.into_iter().enumerate() {
        if let Some(i)=id {result[i]=Some(j);}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overlap() {
        let bids=[vec![(0,136),(1,131)],vec![(0,104)]];
        assert_eq!(assign(&bids,2),vec![Some(1),Some(0)]);
    }
    #[test]
    fn isolated() {
        assert_eq!(assign(&[vec![],vec![(0,90)],vec![(0,140)]],1),vec![None,None,Some(0)]);
    }
    #[test]
    fn crowd() {
        let a=assign(&vec![vec![(0,50),(1,50),(2,50)];50],3);
        for j in 0..3 {assert_eq!(a.iter().filter(|x|**x==Some(j)).count(),1);}
        assert_eq!(assign(&[],0).len(),0);
    }
}
